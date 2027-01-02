//! MyXterm encrypted vault file, format v1 (VAULT-002). The byte-exact specification is
//! `docs/security/VAULT_FORMAT.md`; the threat model is `docs/security/VAULT_THREAT_MODEL.md`; the decision is
//! ADR-0008.
//!
//! This crate is the container only. It is pure: no file IO, no clock, no globals, no OS key store. Randomness comes
//! through the [`Rng`] trait ([`OsRng`] in the app, a fixed generator in tests).
//!
//! Key hierarchy:
//! - master password → NFC → Argon2id(salt, m, t, p) → KEK (32 B). The KEK exists only while a slot is wrapped or
//!   unwrapped and is wiped right after.
//! - KEK → XChaCha20-Poly1305 → wraps the data key DK (random 32 B): the password slot.
//! - device key (optional, kept by the caller in an OS store) → XChaCha20-Poly1305 → wraps the same DK: a device
//!   slot.
//! - DK → XChaCha20-Poly1305 → one ciphertext over the whole payload, with every header byte as associated data,
//!   padded so the file is a multiple of 4 KiB.
//!
//! Operations: [`create`], [`open`] / [`open_with_limits`], [`open_with_device_key`], [`peek`], and on an
//! [`Unlocked`] vault: [`Unlocked::seal`] (bumps the generation), [`Unlocked::read`] / [`Unlocked::reload`],
//! [`Unlocked::rekey`] (new DK, new salt, device slots dropped), [`Unlocked::add_device_slot`] and
//! [`Unlocked::remove_device_slot`].
//!
//! The payload is opaque bytes here; the store layer defines what is inside. Only the DK stays in memory while a
//! vault is unlocked; a decrypted [`Payload`] is wiped when dropped.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod error;
mod kdf;

pub use error::Error;
pub use kdf::{
    CALIBRATION_MAX_T, CALIBRATION_TARGET, CEILING_M_KIB, CEILING_P, CEILING_T, FLOOR_M_KIB,
    FLOOR_T, KdfParams, Limits, kdf_probe,
};

use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305};
use std::fmt;
use zeroize::Zeroizing;

/// First 8 bytes of every vault file.
pub const MAGIC: &[u8; 8] = b"MYXVAULT";
/// The format number this crate reads and writes.
pub const FORMAT_V1: u16 = 1;
/// Format v1's only algorithm suite: Argon2id (v0x13) + XChaCha20-Poly1305.
pub const SUITE_V1: u8 = 1;
/// Largest vault file, in bytes (64 MiB).
pub const MAX_FILE_LEN: usize = 64 << 20;
/// Largest header (bytes before the CRC) of any format version. Readers refuse a larger value before reading it.
pub const MAX_HEADER_LEN: usize = 4096;
/// The file length is always a multiple of this (4 KiB), so it reveals the payload size only to this granularity.
pub const PAD: usize = 4096;
/// Largest number of key slots (one password slot plus device slots).
pub const MAX_SLOTS: usize = 4;
/// Largest number of device slots.
pub const MAX_DEVICE_SLOTS: usize = MAX_SLOTS - 1;
/// Longest master password in UTF-8 bytes, before and after NFC normalisation.
pub const MAX_PASSWORD_BYTES: usize = 4096;
/// True when this build has the `insecure-test-hooks` feature (tests only). The app's build must have it off; a
/// check in `crates/vault-format/floor-check` and in CI asserts that.
pub fn insecure_test_hooks_enabled() -> bool {
    cfg!(feature = "insecure-test-hooks")
}

const PREAMBLE_LEN: usize = 12;
const V1_FIXED_LEN: usize = 54;
const PASSWORD_SLOT_LEN: usize = 114;
const DEVICE_SLOT_LEN: usize = 89;
const SLOT_AAD_PREFIX_LEN: usize = 43;
/// Bytes of an XChaCha20 nonce ([`write_id`]).
pub const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const WRAPPED_LEN: usize = 48;
const LEN_PREFIX: usize = 4;
const SLOT_PASSWORD: u8 = 1;
const SLOT_DEVICE: u8 = 2;

/// A 32-byte key on the heap (stable address, no stack copies when moved), wiped on drop.
pub(crate) type Key32 = Box<Zeroizing<[u8; 32]>>;

pub(crate) fn new_key() -> Key32 {
    Box::new(Zeroizing::new([0u8; 32]))
}

/// Source of random bytes for salts, nonces, ids and keys.
pub trait Rng {
    /// Fill `buf` with random bytes.
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), Error>;
}

/// The operating system's random number generator (`getrandom`).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsRng;

impl Rng for OsRng {
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        getrandom::fill(buf).map_err(|_| Error::Rng)
    }
}

fn random<const N: usize>(rng: &mut dyn Rng) -> Result<[u8; N], Error> {
    let mut out = [0u8; N];
    rng.fill(&mut out)?;
    Ok(out)
}

/// A device key for a device slot (slot type 2). The format only; keeping it in an OS store behind biometrics is
/// the caller's job. Wiped on drop.
pub struct DeviceKey {
    id: [u8; 16],
    key: Key32,
}

impl DeviceKey {
    /// A new random device key and id.
    pub fn generate(rng: &mut dyn Rng) -> Result<DeviceKey, Error> {
        let id = random::<16>(rng)?;
        let mut key = new_key();
        rng.fill(&mut key[..])?;
        Ok(DeviceKey { id, key })
    }

    /// A device key read back from where the caller kept it.
    pub fn from_bytes(id: [u8; 16], key: &[u8; 32]) -> DeviceKey {
        let mut k = new_key();
        k.copy_from_slice(key);
        DeviceKey { id, key: k }
    }

    /// The device key id stored in the slot (not secret).
    pub fn id(&self) -> &[u8; 16] {
        &self.id
    }

    /// The secret key bytes, for the caller to store.
    pub fn key_bytes(&self) -> &[u8; 32] {
        &self.key
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKey")
            .field("id", &self.id)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// A decrypted payload. The whole decrypted buffer is wiped on drop.
pub struct Payload {
    buf: Zeroizing<Vec<u8>>,
    len: usize,
}

impl Payload {
    /// The payload bytes (without the length prefix and padding).
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[LEN_PREFIX..LEN_PREFIX + self.len]
    }
}

impl std::ops::Deref for Payload {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Payload")
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

/// Header facts readable without a key, after the checksum and layout checks ([`peek`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// Format number (always [`FORMAT_V1`] here).
    pub format: u16,
    /// Random id of this vault, kept across password changes.
    pub vault_id: [u8; 16],
    /// Random id of the current data key; changes on every re-key.
    pub key_id: [u8; 16],
    /// Write counter: 1 after creation, +1 on every write.
    pub generation: u64,
    /// The password slot's Argon2id parameters.
    pub kdf: KdfParams,
    /// The password slot's salt. With the key id and the parameters it says whether two files need one key derivation or
    /// two (SYNC-001, M12). Not secret.
    pub salt: [u8; 32],
    /// Ids of the device slots, in file order.
    pub device_slots: Vec<[u8; 16]>,
}

#[derive(Clone, PartialEq, Eq)]
struct PasswordSlot {
    params: KdfParams,
    salt: [u8; 32],
    nonce: [u8; NONCE_LEN],
    wrapped: [u8; WRAPPED_LEN],
}

#[derive(Clone, PartialEq, Eq)]
struct DeviceSlot {
    id: [u8; 16],
    nonce: [u8; NONCE_LEN],
    wrapped: [u8; WRAPPED_LEN],
}

/// The v1 header. Holds no secret: the slots carry wrapped (encrypted) keys only.
#[derive(Clone, PartialEq, Eq)]
struct Header {
    vault_id: [u8; 16],
    key_id: [u8; 16],
    generation: u64,
    password: PasswordSlot,
    devices: Vec<DeviceSlot>,
}

impl Header {
    fn header_len(&self) -> usize {
        V1_FIXED_LEN + PASSWORD_SLOT_LEN + DEVICE_SLOT_LEN * self.devices.len()
    }

    /// Header bytes `[0, header_len)` followed by their CRC32.
    fn encode(&self) -> Vec<u8> {
        let header_len = self.header_len();
        let mut out = Vec::with_capacity(header_len + 4);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_V1.to_le_bytes());
        out.extend_from_slice(&(header_len as u16).to_le_bytes());
        out.push(SUITE_V1);
        out.push((1 + self.devices.len()) as u8);
        out.extend_from_slice(&self.vault_id);
        out.extend_from_slice(&self.key_id);
        out.extend_from_slice(&self.generation.to_le_bytes());
        let p = &self.password;
        out.push(SLOT_PASSWORD);
        out.extend_from_slice(&p.params.m_kib().to_le_bytes());
        out.extend_from_slice(&p.params.t().to_le_bytes());
        out.push(p.params.p());
        out.extend_from_slice(&p.salt);
        out.extend_from_slice(&p.nonce);
        out.extend_from_slice(&p.wrapped);
        for d in &self.devices {
            out.push(SLOT_DEVICE);
            out.extend_from_slice(&d.id);
            out.extend_from_slice(&d.nonce);
            out.extend_from_slice(&d.wrapped);
        }
        debug_assert_eq!(out.len(), header_len);
        let crc = crc32fast::hash(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    fn slot_aad_prefix(&self) -> [u8; SLOT_AAD_PREFIX_LEN] {
        let mut a = [0u8; SLOT_AAD_PREFIX_LEN];
        a[..8].copy_from_slice(MAGIC);
        a[8..10].copy_from_slice(&FORMAT_V1.to_le_bytes());
        a[10] = SUITE_V1;
        a[11..27].copy_from_slice(&self.vault_id);
        a[27..43].copy_from_slice(&self.key_id);
        a
    }

    /// Slot AAD for the password slot: prefix | type 1 | m_kib | t | p | salt (85 bytes).
    fn password_aad(&self, params: &KdfParams, salt: &[u8; 32]) -> [u8; SLOT_AAD_PREFIX_LEN + 42] {
        let mut a = [0u8; SLOT_AAD_PREFIX_LEN + 42];
        a[..SLOT_AAD_PREFIX_LEN].copy_from_slice(&self.slot_aad_prefix());
        a[43] = SLOT_PASSWORD;
        a[44..48].copy_from_slice(&params.m_kib().to_le_bytes());
        a[48..52].copy_from_slice(&params.t().to_le_bytes());
        a[52] = params.p();
        a[53..85].copy_from_slice(salt);
        a
    }

    /// Slot AAD for a device slot: prefix | type 2 | device key id (60 bytes).
    fn device_aad(&self, id: &[u8; 16]) -> [u8; SLOT_AAD_PREFIX_LEN + 17] {
        let mut a = [0u8; SLOT_AAD_PREFIX_LEN + 17];
        a[..SLOT_AAD_PREFIX_LEN].copy_from_slice(&self.slot_aad_prefix());
        a[43] = SLOT_DEVICE;
        a[44..60].copy_from_slice(id);
        a
    }

    fn info(&self) -> Info {
        Info {
            format: FORMAT_V1,
            vault_id: self.vault_id,
            key_id: self.key_id,
            generation: self.generation,
            kdf: self.password.params,
            salt: self.password.salt,
            device_slots: self.devices.iter().map(|d| d.id).collect(),
        }
    }
}

fn aead_seal(
    key: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    buf: &mut [u8],
) -> Result<[u8; TAG_LEN], Error> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let tag = cipher
        .encrypt_inout_detached(nonce.into(), aad, buf.into())
        .map_err(|_| Error::TooLarge)?;
    Ok(tag.into())
}

fn aead_open(
    key: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    buf: &mut [u8],
    tag: &[u8; TAG_LEN],
) -> bool {
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt_inout_detached(nonce.into(), aad, buf.into(), tag.into())
        .is_ok()
}

/// Wrap `dk` under `kek`: the DK is copied into the output and encrypted in place there.
fn wrap(
    kek: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    dk: &[u8; 32],
) -> Result<[u8; WRAPPED_LEN], Error> {
    let mut w = [0u8; WRAPPED_LEN];
    w[..32].copy_from_slice(dk);
    let tag = aead_seal(kek, nonce, aad, &mut w[..32])?;
    w[32..].copy_from_slice(&tag);
    Ok(w)
}

/// Unwrap into a fresh wiped-on-drop key. `None` if the tag does not verify.
fn unwrap(
    kek: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    wrapped: &[u8; WRAPPED_LEN],
) -> Option<Key32> {
    let mut dk = new_key();
    dk.copy_from_slice(&wrapped[..32]);
    let tag: [u8; TAG_LEN] = wrapped[32..].try_into().ok()?;
    aead_open(kek, nonce, aad, &mut dk[..], &tag).then_some(dk)
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Damaged)?;
        let s = self.b.get(self.pos..end).ok_or(Error::Damaged)?;
        self.pos = end;
        Ok(s)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        self.take(N)?.try_into().map_err(|_| Error::Damaged)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.array()?))
    }
}

struct Parsed<'a> {
    header: Header,
    aad: &'a [u8],
    nonce: [u8; NONCE_LEN],
    ciphertext: &'a [u8],
    tag: [u8; TAG_LEN],
}

/// Structural parse, in the order of VAULT_FORMAT.md §9. Nothing larger than the header is allocated, and no key
/// material is touched.
fn parse<'a>(bytes: &'a [u8], limits: &Limits) -> Result<Parsed<'a>, Error> {
    let limits = limits.clamped();
    if bytes.len() < MAGIC.len() {
        return Err(if MAGIC.starts_with(bytes) {
            Error::Damaged
        } else {
            Error::NotAVault
        });
    }
    // The magic first, so a large file of another kind says "not a vault" rather than "too large".
    if &bytes[..MAGIC.len()] != MAGIC {
        return Err(Error::NotAVault);
    }
    if bytes.len() > limits.max_file_len {
        return Err(Error::TooLarge);
    }
    if bytes.len() < PREAMBLE_LEN {
        return Err(Error::Damaged);
    }
    let format = u16::from_le_bytes([bytes[8], bytes[9]]);
    let header_len = usize::from(u16::from_le_bytes([bytes[10], bytes[11]]));
    if !(PREAMBLE_LEN..=MAX_HEADER_LEN).contains(&header_len) || bytes.len() < header_len + 4 {
        return Err(Error::Damaged);
    }
    let stored_crc = u32::from_le_bytes(
        bytes[header_len..header_len + 4]
            .try_into()
            .map_err(|_| Error::Damaged)?,
    );
    if crc32fast::hash(&bytes[..header_len]) != stored_crc {
        return Err(Error::Damaged);
    }
    match format {
        FORMAT_V1 => {}
        0 => return Err(Error::Damaged),
        format => return Err(Error::NewerFormat { format }),
    }
    let header = parse_v1(&bytes[..header_len])?;
    if !header.password.params.within(&limits) {
        return Err(Error::ParamsOutOfRange);
    }
    let body = header_len + 4;
    let len = bytes.len();
    if !len.is_multiple_of(PAD) || len < body + NONCE_LEN + LEN_PREFIX + TAG_LEN {
        return Err(Error::Damaged);
    }
    let nonce = bytes[body..body + NONCE_LEN]
        .try_into()
        .map_err(|_| Error::Damaged)?;
    let tag = bytes[len - TAG_LEN..]
        .try_into()
        .map_err(|_| Error::Damaged)?;
    Ok(Parsed {
        header,
        aad: &bytes[..header_len],
        nonce,
        ciphertext: &bytes[body + NONCE_LEN..len - TAG_LEN],
        tag,
    })
}

fn parse_v1(h: &[u8]) -> Result<Header, Error> {
    let mut r = Reader {
        b: h,
        pos: PREAMBLE_LEN,
    };
    if r.u8()? != SUITE_V1 {
        return Err(Error::Damaged);
    }
    let slot_count = usize::from(r.u8()?);
    if !(1..=MAX_SLOTS).contains(&slot_count) {
        return Err(Error::Damaged);
    }
    let vault_id = r.array()?;
    let key_id = r.array()?;
    let generation = r.u64()?;
    if r.u8()? != SLOT_PASSWORD {
        return Err(Error::Damaged);
    }
    let (m_kib, t, p) = (r.u32()?, r.u32()?, r.u8()?);
    let password = PasswordSlot {
        params: KdfParams::from_raw(m_kib, t, p),
        salt: r.array()?,
        nonce: r.array()?,
        wrapped: r.array()?,
    };
    let mut devices: Vec<DeviceSlot> = Vec::with_capacity(slot_count - 1);
    for _ in 1..slot_count {
        if r.u8()? != SLOT_DEVICE {
            return Err(Error::Damaged);
        }
        let slot = DeviceSlot {
            id: r.array()?,
            nonce: r.array()?,
            wrapped: r.array()?,
        };
        if devices.iter().any(|d| d.id == slot.id) {
            return Err(Error::Damaged);
        }
        devices.push(slot);
    }
    if r.pos != h.len() {
        return Err(Error::Damaged);
    }
    Ok(Header {
        vault_id,
        key_id,
        generation,
        password,
        devices,
    })
}

/// Decrypt and check the payload framing. Any failure after a key unwrapped is [`Error::Damaged`].
fn decrypt_payload(dk: &[u8; 32], parsed: &Parsed<'_>) -> Result<Payload, Error> {
    let mut buf: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::new());
    buf.try_reserve_exact(parsed.ciphertext.len())
        .map_err(|_| Error::OutOfMemory)?;
    buf.extend_from_slice(parsed.ciphertext);
    if !aead_open(dk, &parsed.nonce, parsed.aad, &mut buf[..], &parsed.tag) {
        return Err(Error::Damaged);
    }
    let len =
        u32::from_le_bytes(buf[..LEN_PREFIX].try_into().map_err(|_| Error::Damaged)?) as usize;
    if len > buf.len() - LEN_PREFIX || buf[LEN_PREFIX + len..].iter().any(|&b| b != 0) {
        return Err(Error::Damaged);
    }
    Ok(Payload { buf, len })
}

/// Header + CRC | payload nonce | XChaCha20-Poly1305(DK, len u32 | payload | zero padding, AAD = header) | tag,
/// with the total length rounded up to a multiple of [`PAD`]. The plaintext is written only into the pre-sized
/// output buffer and encrypted there in place.
fn encode_file(
    header: &Header,
    dk: &[u8; 32],
    payload: &[u8],
    rng: &mut dyn Rng,
) -> Result<Vec<u8>, Error> {
    let head = header.encode();
    let header_len = head.len() - 4;
    if payload.len() > MAX_FILE_LEN {
        return Err(Error::TooLarge);
    }
    let payload_len = u32::try_from(payload.len()).map_err(|_| Error::TooLarge)?;
    let min = head.len() + NONCE_LEN + LEN_PREFIX + payload.len() + TAG_LEN;
    let total = min.div_ceil(PAD) * PAD;
    if total > MAX_FILE_LEN {
        return Err(Error::TooLarge);
    }
    let nonce = random::<NONCE_LEN>(rng)?;
    let mut out = Zeroizing::new(Vec::with_capacity(total));
    out.extend_from_slice(&head);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(payload);
    out.resize(total - TAG_LEN, 0);
    let (front, plaintext) = out.split_at_mut(head.len() + NONCE_LEN);
    let tag = aead_seal(dk, &nonce, &front[..header_len], plaintext)?;
    out.extend_from_slice(&tag);
    debug_assert_eq!(out.len(), total);
    // The buffer now holds only ciphertext; hand it out without wiping.
    Ok(std::mem::take(&mut *out))
}

/// New DK, key id, salt and password slot for `password` (creation and re-key).
fn new_key_material(
    vault_id: [u8; 16],
    password: &str,
    params: KdfParams,
    rng: &mut dyn Rng,
) -> Result<(Key32, Header), Error> {
    // The floor holds on every write, whatever the caller passes (for example parameters read from a weak file).
    if !params.allowed_for_writing() {
        return Err(Error::ParamsNotAllowed);
    }
    let pw = kdf::normalize(password).ok_or(Error::InvalidPassword)?;
    let mut dk = new_key();
    rng.fill(&mut dk[..])?;
    let key_id = random::<16>(rng)?;
    let salt = random::<32>(rng)?;
    let nonce = random::<NONCE_LEN>(rng)?;
    let mut header = Header {
        vault_id,
        key_id,
        generation: 1,
        password: PasswordSlot {
            // As stored in the file: without the test-only marker, so `info().kdf` never passes the floor check.
            params: KdfParams::from_raw(params.m_kib(), params.t(), params.p()),
            salt,
            nonce,
            wrapped: [0; WRAPPED_LEN],
        },
        devices: Vec::new(),
    };
    let kek = kdf::derive(pw.as_bytes(), &salt, &params)?;
    drop(pw);
    let aad = header.password_aad(&params, &salt);
    header.password.wrapped = wrap(&kek, &nonce, &aad, &dk)?;
    drop(kek);
    Ok((dk, header))
}

/// Create a new vault protected by `password` (NFC-normalised), with an empty payload. Returns the file bytes and
/// the unlocked vault (generation 1). Fails with [`Error::InvalidPassword`] for an empty or over-long password.
/// Password strength rules (length floor, blocklist) belong to the caller.
pub fn create(
    password: &str,
    params: KdfParams,
    rng: &mut dyn Rng,
) -> Result<(Vec<u8>, Unlocked), Error> {
    let vault_id = random::<16>(rng)?;
    let (dk, header) = new_key_material(vault_id, password, params, rng)?;
    let bytes = encode_file(&header, &dk, &[], rng)?;
    Ok((bytes, Unlocked { dk, header }))
}

/// Header facts without a key. Runs every structural check that [`open`] runs before the KDF.
pub fn peek(bytes: &[u8]) -> Result<Info, Error> {
    parse(bytes, &Limits::default()).map(|p| p.header.info())
}

/// Tells two files apart that have the same generation: the random nonce of the payload, fresh on every write. Not secret,
/// and as unauthenticated as [`peek`] until the file was read with its key.
pub fn write_id(bytes: &[u8]) -> Result<[u8; NONCE_LEN], Error> {
    parse(bytes, &Limits::default()).map(|p| p.nonce)
}

/// Open with the master password and the format's default limits. See [`open_with_limits`].
pub fn open(bytes: &[u8], password: &str) -> Result<(Unlocked, Payload), Error> {
    open_with_limits(bytes, password, &Limits::default())
}

/// Open with the master password. Every structural check (size, magic, checksum, format, layout, KDF parameters)
/// runs before the KDF allocates anything. Then: KDF → KEK → unwrap the DK (failure: [`Error::WrongPassword`]) →
/// wipe the KEK → decrypt the payload (failure: [`Error::Damaged`]). Never returns a partial result.
pub fn open_with_limits(
    bytes: &[u8],
    password: &str,
    limits: &Limits,
) -> Result<(Unlocked, Payload), Error> {
    let parsed = parse(bytes, limits)?;
    // No valid file has an empty or over-long password (create refuses them).
    let pw = kdf::normalize(password).ok_or(Error::WrongPassword)?;
    let slot = &parsed.header.password;
    let kek = kdf::derive(pw.as_bytes(), &slot.salt, &slot.params)?;
    drop(pw);
    let aad = parsed.header.password_aad(&slot.params, &slot.salt);
    let dk = unwrap(&kek, &slot.nonce, &aad, &slot.wrapped);
    drop(kek);
    let dk = dk.ok_or(Error::WrongPassword)?;
    let payload = decrypt_payload(&dk, &parsed)?;
    Ok((
        Unlocked {
            dk,
            header: parsed.header,
        },
        payload,
    ))
}

/// Open with a device key (device slot, no KDF). Fails with [`Error::WrongDeviceKey`] when there is no slot with
/// this key's id or the key does not unwrap it.
pub fn open_with_device_key(
    bytes: &[u8],
    device_key: &DeviceKey,
) -> Result<(Unlocked, Payload), Error> {
    let parsed = parse(bytes, &Limits::default())?;
    let slot = parsed
        .header
        .devices
        .iter()
        .find(|d| d.id == device_key.id)
        .ok_or(Error::WrongDeviceKey)?;
    let aad = parsed.header.device_aad(&slot.id);
    let dk =
        unwrap(&device_key.key, &slot.nonce, &aad, &slot.wrapped).ok_or(Error::WrongDeviceKey)?;
    let payload = decrypt_payload(&dk, &parsed)?;
    Ok((
        Unlocked {
            dk,
            header: parsed.header,
        },
        payload,
    ))
}

/// Open with the data key itself ([`Unlocked::data_key`]), without a key derivation: for the encrypted sync (SYNC-001,
/// ADR-0019), whose password is a random string made by MyXterm and whose data key is kept in the OS key store. The vault
/// of ADR-0008 never does this. Fails with [`Error::Damaged`] when the key isn't this file's.
pub fn open_with_data_key(bytes: &[u8], data_key: &[u8; 32]) -> Result<(Unlocked, Payload), Error> {
    let parsed = parse(bytes, &Limits::default())?;
    let payload = decrypt_payload(data_key, &parsed)?;
    let mut dk = new_key();
    dk.copy_from_slice(data_key);
    Ok((
        Unlocked {
            dk,
            header: parsed.header,
        },
        payload,
    ))
}

/// An unlocked vault: the data key and the (non-secret) header it belongs to. The DK is wiped on drop. Holds no
/// decrypted payload.
pub struct Unlocked {
    dk: Key32,
    header: Header,
}

impl fmt::Debug for Unlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unlocked")
            .field("generation", &self.header.generation)
            .field("device_slots", &self.header.devices.len())
            .finish_non_exhaustive()
    }
}

impl Unlocked {
    /// Header facts of the vault as last read or written.
    pub fn info(&self) -> Info {
        self.header.info()
    }

    /// The data key, for [`open_with_data_key`]: whoever has it reads and writes every file of this key id. Only the
    /// encrypted sync (SYNC-001, ADR-0019) takes it out, to put it into the OS key store. Wiped on drop.
    pub fn data_key(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(**self.dk)
    }

    /// The generation of the vault as last read or written.
    pub fn generation(&self) -> u64 {
        self.header.generation
    }

    /// True when the password slot's KDF parameters are below the creation floor. The caller then re-keys with the
    /// same password and **fresh** parameters, `KdfParams::for_total_memory(..).calibrated(..)`, never with
    /// `info().kdf` (the file's own weak values, which [`Unlocked::rekey`] refuses).
    pub fn kdf_below_floor(&self) -> bool {
        self.header.password.params.below_floor()
    }

    fn next_generation(&self) -> Result<u64, Error> {
        self.header
            .generation
            .checked_add(1)
            .ok_or(Error::GenerationOverflow)
    }

    /// Encrypt `payload` as the next generation: same DK and slots, a fresh payload nonce. Two seals of the same
    /// payload give different bytes. The state changes only on success.
    pub fn seal(&mut self, payload: &[u8], rng: &mut dyn Rng) -> Result<Vec<u8>, Error> {
        let mut next = self.header.clone();
        next.generation = self.next_generation()?;
        let bytes = encode_file(&next, &self.dk, payload, rng)?;
        self.header = next;
        Ok(bytes)
    }

    fn parse_own<'a>(&self, bytes: &'a [u8]) -> Result<Parsed<'a>, Error> {
        let parsed = parse(bytes, &Limits::default())?;
        if parsed.header.vault_id != self.header.vault_id {
            return Err(Error::OtherVault);
        }
        if parsed.header.key_id != self.header.key_id {
            return Err(Error::StaleKey);
        }
        Ok(parsed)
    }

    /// Decrypt a file of this vault with the DK (no password, no KDF), whatever its generation. The state is
    /// unchanged. [`Error::OtherVault`] for another vault, [`Error::StaleKey`] after a re-key elsewhere.
    ///
    /// Both of those come from header bytes compared **before** any tag check, so anyone who can write the file
    /// can provoke them. They are hints for the message, never a reason to drop the DK, delete a backup or change
    /// stored state.
    pub fn read(&self, bytes: &[u8]) -> Result<Payload, Error> {
        let parsed = self.parse_own(bytes)?;
        decrypt_payload(&self.dk, &parsed)
    }

    /// Like [`Unlocked::read`], and on success adopt the file's header (generation and slots), for example after
    /// another process wrote a newer generation.
    ///
    /// It also adopts an **older** generation (an authentic older copy: rollback). The caller compares
    /// [`Unlocked::generation`] before and after and decides; the store layer keeps "last seen generation".
    pub fn reload(&mut self, bytes: &[u8]) -> Result<Payload, Error> {
        let parsed = self.parse_own(bytes)?;
        let payload = decrypt_payload(&self.dk, &parsed)?;
        self.header = parsed.header;
        Ok(payload)
    }

    /// Password change: a new DK, a new key id and a new salt; `payload` is re-encrypted under the new DK; every
    /// device slot is dropped (they wrap the old DK) and must be enrolled again. The vault id is kept and the
    /// generation goes up by one. An old copy of the file still opens with the old password, but neither the old
    /// password nor the old DK opens the new file. This holds the DK already, so it does not check the current
    /// password: the caller asks for it again (and opens the file with it) before offering a password change.
    pub fn rekey(
        &mut self,
        new_password: &str,
        params: KdfParams,
        payload: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<Vec<u8>, Error> {
        let generation = self.next_generation()?;
        let (dk, mut header) = new_key_material(self.header.vault_id, new_password, params, rng)?;
        header.generation = generation;
        let bytes = encode_file(&header, &dk, payload, rng)?;
        self.dk = dk;
        self.header = header;
        Ok(bytes)
    }

    /// Add a device slot wrapping the current DK under `device_key`. `payload` is re-sealed because the header (the
    /// payload's associated data) changes; the generation goes up by one.
    pub fn add_device_slot(
        &mut self,
        device_key: &DeviceKey,
        payload: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<Vec<u8>, Error> {
        if self.header.devices.iter().any(|d| d.id == device_key.id) {
            return Err(Error::DuplicateDeviceSlot);
        }
        if self.header.devices.len() >= MAX_DEVICE_SLOTS {
            return Err(Error::SlotsFull);
        }
        let mut next = self.header.clone();
        next.generation = self.next_generation()?;
        let nonce = random::<NONCE_LEN>(rng)?;
        let aad = next.device_aad(&device_key.id);
        let wrapped = wrap(&device_key.key, &nonce, &aad, &self.dk)?;
        next.devices.push(DeviceSlot {
            id: device_key.id,
            nonce,
            wrapped,
        });
        let bytes = encode_file(&next, &self.dk, payload, rng)?;
        self.header = next;
        Ok(bytes)
    }

    /// Remove the device slot with this id; `payload` is re-sealed and the generation goes up by one. The DK is not
    /// changed, so this does not revoke a copy of the device key that was taken earlier: use [`Unlocked::rekey`]
    /// for that.
    pub fn remove_device_slot(
        &mut self,
        id: &[u8; 16],
        payload: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<Vec<u8>, Error> {
        let mut next = self.header.clone();
        let before = next.devices.len();
        next.devices.retain(|d| &d.id != id);
        if next.devices.len() == before {
            return Err(Error::NoSuchDeviceSlot);
        }
        next.generation = self.next_generation()?;
        let bytes = encode_file(&next, &self.dk, payload, rng)?;
        self.header = next;
        Ok(bytes)
    }

    /// Test-only: the data key, to prove that an old DK cannot open a re-keyed file.
    #[cfg(feature = "insecure-test-hooks")]
    pub fn data_key_for_tests(&self) -> [u8; 32] {
        **self.dk
    }
}
