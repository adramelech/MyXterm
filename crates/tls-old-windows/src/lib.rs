//! TLS for remote desktops on Windows Server 2012 R2 and 2008 R2 (BUG-323).
//!
//! With the RSA certificate that Windows makes for Remote Desktop, those systems offer no cipher suite that rustls has:
//! ECDHE only with AES-CBC, AES-GCM only without forward secrecy or with DHE. They close the connection after the
//! ClientHello. [`provider`] is rustls's own provider plus **one** suite they do have,
//! `TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256`, as the last choice.
//!
//! - Forward secrecy stays, SHA-1 and RSA key exchange stay out. The server's certificate and pins are checked as before.
//! - Nobody on the path can force it: the suites offered are part of the signed handshake of TLS 1.2 and 1.3.
//! - The weak point of CBC suites is the order "MAC, then encrypt": a client that takes longer for one kind of broken
//!   record than for another gives plaintext away (Lucky Thirteen). So nothing of it is written here: AWS-LC's
//!   `EVP_aead_aes_128_cbc_sha256_tls` checks MAC and padding in constant time, and every failure is the same error,
//!   which ends the connection.
//!
//! For the RDP engine only. FTPS, S3 and the rest don't offer it.
//!
//! Unsafe code: the calls into AWS-LC in [`Ctx`], nothing else.

use aws_lc_sys as sys;
use rustls::crypto::CryptoProvider;
use rustls::crypto::cipher::{
    AeadKey, InboundOpaqueMessage, InboundPlainMessage, KeyBlockShape, MessageDecrypter,
    MessageEncrypter, OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload,
    Tls12AeadAlgorithm, UnsupportedOperationError, make_tls12_aad,
};
use rustls::{
    CipherSuite, CipherSuiteCommon, ConnectionTrafficSecrets, Error, SupportedCipherSuite,
    Tls12CipherSuite,
};
use std::sync::LazyLock;

const MAC: usize = 32;
const KEY: usize = 16;
const BLOCK: usize = 16;
/// The most a TLS record may hold.
const MAX_PLAIN: usize = 16384;
/// Sequence number, type and version. AWS-LC adds the length itself: it is a secret until the padding is checked.
const AD: usize = 11;

/// rustls's usual provider with the suite of old Windows servers as the last choice.
pub fn provider() -> CryptoProvider {
    let mut p = rustls::crypto::aws_lc_rs::default_provider();
    p.cipher_suites.extend(*SUITE);
    p
}

/// Whether a finished handshake chose the suite of old Windows servers.
pub fn is_old(suite: Option<SupportedCipherSuite>) -> bool {
    suite.is_some_and(|s| s.suite() == CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256)
}

/// `None` only if rustls no longer had the suite this one takes its hash, PRF and signatures from (a test holds it).
static SUITE: LazyLock<Option<SupportedCipherSuite>> = LazyLock::new(|| {
    use rustls::crypto::aws_lc_rs::cipher_suite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 as LIKE;
    let SupportedCipherSuite::Tls12(like) = LIKE else {
        return None;
    };
    // The same but for the record cipher: ECDHE signed with RSA, SHA-256 in the PRF.
    let suite: &'static Tls12CipherSuite = Box::leak(Box::new(Tls12CipherSuite {
        common: CipherSuiteCommon {
            suite: CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256,
            hash_provider: like.common.hash_provider,
            // rustls ends a TLS 1.2 connection after this many records sent. With random IVs two equal blocks become
            // likely near 2^64 blocks; 2^32 of the longest records are 2^42.
            confidentiality_limit: 1 << 32,
        },
        prf_provider: like.prf_provider,
        kx: like.kx,
        sign: like.sign,
        aead_alg: &Cbc,
    }));
    Some(SupportedCipherSuite::Tls12(suite))
});

/// The keys come out of the PRF as client MAC, server MAC, client key, server key (RFC 5246 §6.3). rustls has no word
/// for a MAC key, but cuts "key" and "fixed IV" in the same order: the MAC key is its `key`, the AES key its `iv`.
struct Cbc;

impl Tls12AeadAlgorithm for Cbc {
    fn encrypter(&self, mac: AeadKey, key: &[u8], _: &[u8]) -> Box<dyn MessageEncrypter> {
        Box::new(Encrypter(Ctx::new(mac.as_ref(), key, Way::Seal)))
    }

    fn decrypter(&self, mac: AeadKey, key: &[u8]) -> Box<dyn MessageDecrypter> {
        Box::new(Decrypter(Ctx::new(mac.as_ref(), key, Way::Open)))
    }

    fn key_block_shape(&self) -> KeyBlockShape {
        KeyBlockShape {
            enc_key_len: MAC,
            fixed_iv_len: KEY,
            explicit_nonce_len: 0,
        }
    }

    fn extract_keys(
        &self,
        _: AeadKey,
        _: &[u8],
        _: &[u8],
    ) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Err(UnsupportedOperationError)
    }
}

/// `None`: AWS-LC gave no context (out of memory). Then every record fails.
struct Encrypter(Option<Ctx>);
struct Decrypter(Option<Ctx>);

/// How long `plain` bytes are with MAC and padding (1 to 16 bytes, to whole blocks).
const fn sealed_len(plain: usize) -> usize {
    (plain + MAC) / BLOCK * BLOCK + BLOCK
}

fn ad_of(full: [u8; 13]) -> [u8; AD] {
    let mut ad = [0; AD];
    ad.copy_from_slice(&full[..AD]);
    ad
}

impl MessageEncrypter for Encrypter {
    fn encrypt(
        &mut self,
        msg: OutboundPlainMessage<'_>,
        seq: u64,
    ) -> Result<OutboundOpaqueMessage, Error> {
        let plain = msg.payload.len();
        let ad = ad_of(make_tls12_aad(seq, msg.typ, msg.version, plain));
        // Every record has a new random IV; a predictable one is what the BEAST attack on TLS 1.0 needs.
        let mut iv = [0; BLOCK];
        aws_lc_rs::rand::fill(&mut iv).map_err(|_| Error::EncryptError)?;
        let mut out = PrefixedPayload::with_capacity(self.encrypted_payload_len(plain));
        out.extend_from_slice(&iv);
        out.extend_from_chunks(&msg.payload);
        out.extend_from_slice(&[0; MAC + BLOCK][..sealed_len(plain) - plain]);
        let ctx = self.0.as_mut().ok_or(Error::EncryptError)?;
        ctx.seal(&iv, &ad, &mut out.as_mut()[BLOCK..], plain)
            .ok_or(Error::EncryptError)?;
        Ok(OutboundOpaqueMessage::new(msg.typ, msg.version, out))
    }

    fn encrypted_payload_len(&self, plain: usize) -> usize {
        BLOCK + sealed_len(plain)
    }
}

impl MessageDecrypter for Decrypter {
    fn decrypt<'a>(
        &mut self,
        mut msg: InboundOpaqueMessage<'a>,
        seq: u64,
    ) -> Result<InboundPlainMessage<'a>, Error> {
        // What anybody sees of a record, so it may be refused early: the IV, then whole blocks, room for the MAC.
        let sealed = msg.payload.len().saturating_sub(BLOCK);
        if sealed < sealed_len(0) || !sealed.is_multiple_of(BLOCK) {
            return Err(Error::DecryptError);
        }
        let ad = ad_of(make_tls12_aad(seq, msg.typ, msg.version, 0));
        let mut iv = [0; BLOCK];
        iv.copy_from_slice(&msg.payload[..BLOCK]);
        let ctx = self.0.as_mut().ok_or(Error::DecryptError)?;
        let plain = ctx
            .open(&iv, &ad, &mut msg.payload[BLOCK..])
            .ok_or(Error::DecryptError)?;
        if plain > MAX_PLAIN {
            return Err(Error::PeerSentOversizedRecord);
        }
        Ok(msg.into_plain_message_range(BLOCK..BLOCK + plain))
    }
}

#[derive(Clone, Copy)]
enum Way {
    Seal,
    Open,
}

/// The keys of one direction in AWS-LC. On the heap and never moved.
struct Ctx(Box<sys::EVP_AEAD_CTX>);

// SAFETY: the context belongs to its owner alone, nothing in it is bound to a thread, and it is used through `&mut`.
unsafe impl Send for Ctx {}
// SAFETY: as above; `&Ctx` gives access to nothing.
unsafe impl Sync for Ctx {}

impl Ctx {
    fn new(mac: &[u8], key: &[u8], way: Way) -> Option<Ctx> {
        if mac.len() != MAC || key.len() != KEY {
            return None;
        }
        let mut both = [0; MAC + KEY];
        both[..MAC].copy_from_slice(mac);
        both[MAC..].copy_from_slice(key);
        // SAFETY: the context is a plain C struct (pointers and bytes) for which all zeros is what `EVP_AEAD_CTX_zero`
        // makes, and which may be cleaned up in that state. `both` is as long as we say, and copied by the call.
        let (made, ctx) = unsafe {
            let mut ctx = Ctx(Box::new(std::mem::zeroed()));
            let made = sys::EVP_AEAD_CTX_init_with_direction(
                &mut *ctx.0,
                sys::EVP_aead_aes_128_cbc_sha256_tls(),
                both.as_ptr(),
                both.len(),
                0, // the usual tag length
                match way {
                    Way::Seal => sys::evp_aead_direction_t_evp_aead_seal,
                    Way::Open => sys::evp_aead_direction_t_evp_aead_open,
                },
            );
            sys::OPENSSL_cleanse(both.as_mut_ptr().cast(), both.len());
            (made, ctx)
        };
        ctx.done(made == 1).then_some(ctx)
    }

    /// Encrypts the first `plain` bytes of `buf` in place, with MAC and padding behind them. `buf` is exactly as long as
    /// the result.
    fn seal(
        &mut self,
        iv: &[u8; BLOCK],
        ad: &[u8; AD],
        buf: &mut [u8],
        plain: usize,
    ) -> Option<()> {
        if buf.len() != sealed_len(plain) {
            return None;
        }
        let mut len = 0;
        // SAFETY: input and output are the same buffer, which the function allows; it writes at most `buf.len()` bytes and
        // `plain` is less than that. All the lengths are those of the slices.
        let ok = unsafe {
            sys::EVP_AEAD_CTX_seal(
                &raw mut *self.0,
                buf.as_mut_ptr(),
                &mut len,
                buf.len(),
                iv.as_ptr(),
                iv.len(),
                buf.as_ptr(),
                plain,
                ad.as_ptr(),
                ad.len(),
            )
        };
        self.done(ok == 1 && len == buf.len()).then_some(())
    }

    /// Decrypts `buf` in place: how many bytes of it are the text. `None` for every kind of broken record.
    fn open(&mut self, iv: &[u8; BLOCK], ad: &[u8; AD], buf: &mut [u8]) -> Option<usize> {
        let mut len = 0;
        // SAFETY: as in `seal`. The caller passes whole blocks, so nothing is left over in the cipher after a refusal.
        let ok = unsafe {
            sys::EVP_AEAD_CTX_open(
                &raw mut *self.0,
                buf.as_mut_ptr(),
                &mut len,
                buf.len(),
                iv.as_ptr(),
                iv.len(),
                buf.as_ptr(),
                buf.len(),
                ad.as_ptr(),
                ad.len(),
            )
        };
        self.done(ok == 1 && len <= buf.len()).then_some(len)
    }

    /// AWS-LC keeps a list of errors per thread, which others on this thread read, too: nothing of ours stays in it.
    fn done(&self, ok: bool) -> bool {
        if !ok {
            // SAFETY: no arguments; it empties this thread's list.
            unsafe { sys::ERR_clear_error() };
        }
        ok
    }
}

impl Drop for Ctx {
    fn drop(&mut self) {
        // SAFETY: made in `new`, cleaned up once. It wipes and frees the keys.
        unsafe { sys::EVP_AEAD_CTX_cleanup(&mut *self.0) }
    }
}

#[cfg(test)]
mod tests;
