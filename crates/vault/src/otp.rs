//! One-time codes for sign-in (OTP-001, OTP-002): time-based (TOTP, RFC 6238) and counter-based (HOTP, RFC 4226).
//!
//! A code belongs to one destination: user, host, port and the host keys the person bound it to. The seed never leaves
//! this module: [`OtpStore::release_code`] hands out one code, for exactly that destination, each time step or count at
//! most once. Seeds have their own record format, their own keychain accounts (`otp-…`) and their own index file, so no path
//! that releases passwords can ever reach one, and versions without this module keep reading `credentials.toml`.
//!
//! No text of an error here ever contains what was typed or stored.

use crate::credentials::{Reader, push_text};
use crate::{Error, Result, Secret, SecretStore};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::Zeroizing;

/// The index file's name, beside `credentials.toml`.
pub const FILE_NAME: &str = "one-time-codes.toml";
/// Longest accepted `otpauth://` link or seed text.
pub const MAX_INPUT: usize = 4096;
/// Host keys one code may be bound to.
pub const MAX_KEYS: usize = 8;
const SEED_BYTES: std::ops::RangeInclusive<usize> = 10..=128;
const MAX_CODES: usize = 10_000;
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// 2 added [`OtpRow::counter`], and is written only where one is there.
const FILE_VERSION: u32 = 2;
const MAGIC: &[u8; 4] = b"MXO\x01";
/// A record with a counter where the other has the period. A version that knows only the first refuses it.
const MAGIC_COUNTER: &[u8; 4] = b"MXO\x02";
/// A code with less than this left in its step isn't handed out: it would arrive too late.
const TOO_LATE_SECS: u64 = 2;

/// The hash of a code generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Sha1,
    Sha256,
    Sha512,
}

/// What changes from code to code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moving {
    /// The time, in steps of this many seconds.
    Time(u16),
    /// The count of the next code. It is stored counted on before the code is handed out.
    Counter(u64),
}

/// A code generator as typed, pasted or read from a picture: not stored yet.
#[derive(Debug)]
pub struct Generator {
    seed: Secret,
    algorithm: Algorithm,
    digits: u8,
    moving: Moving,
}

fn invalid(why: &str) -> Error {
    Error::Invalid(why.into())
}

impl Generator {
    /// What a person pasted or typed: an `otpauth://totp/…` or `otpauth://hotp/…` link, or the setup key alone (base32,
    /// as sites show it under "can't scan the code?": SHA-1, 6 digits, 30 seconds).
    pub fn parse(input: &str) -> Result<Generator> {
        let input = input.trim();
        if input.len() > MAX_INPUT {
            return Err(invalid("the setup key is too long"));
        }
        let scheme = |s: &str| {
            input
                .get(..s.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(s))
        };
        if scheme("otpauth-migration:") {
            return Err(invalid(
                "this is an export of a whole authenticator app; use the setup key or link of one account",
            ));
        }
        if scheme("otpauth://") {
            return Generator::parse_link(&input["otpauth://".len()..]);
        }
        Generator::new(decode_seed(input)?, Algorithm::Sha1, 6, Moving::Time(30))
    }

    /// Whether its codes count up instead of following the time.
    pub fn counts(&self) -> bool {
        matches!(self.moving, Moving::Counter(_))
    }

    pub fn digits(&self) -> u8 {
        self.digits
    }

    fn parse_link(rest: &str) -> Result<Generator> {
        let (path, query) = rest
            .split_once('?')
            .ok_or_else(|| invalid("the otpauth link has no setup key"))?;
        let kind = path.split('/').next().unwrap_or_default();
        let counts = kind.eq_ignore_ascii_case("hotp");
        if !counts && !kind.eq_ignore_ascii_case("totp") {
            return Err(invalid(
                "this otpauth link is for neither time-based nor counter-based codes",
            ));
        }
        let (mut seed, mut algorithm, mut digits, mut period) = (None, Algorithm::Sha1, 6, 30);
        let mut counter = None;
        let mut seen = std::collections::HashSet::new();
        let query = query.split('#').next().unwrap_or_default();
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let name = name.to_ascii_lowercase();
            let known =
                ["secret", "algorithm", "digits", "period", "counter"].contains(&name.as_str());
            if known && !seen.insert(name.clone()) {
                return Err(invalid("the otpauth link names a setting twice"));
            }
            match name.as_str() {
                "secret" => {
                    let text = Zeroizing::new(
                        percent_encoding::percent_decode_str(value)
                            .decode_utf8()
                            .map_err(|_| invalid("the setup key isn't valid"))?
                            .into_owned(),
                    );
                    seed = Some(decode_seed(&text)?);
                }
                "algorithm" => {
                    algorithm = match value.to_ascii_uppercase().as_str() {
                        "SHA1" => Algorithm::Sha1,
                        "SHA256" => Algorithm::Sha256,
                        "SHA512" => Algorithm::Sha512,
                        _ => return Err(invalid("the otpauth link uses an unknown algorithm")),
                    }
                }
                "digits" => {
                    digits = value
                        .parse()
                        .map_err(|_| invalid("codes must have 6 to 8 digits"))?;
                }
                "counter" if counts => {
                    counter = Some(
                        (value.parse().ok())
                            .ok_or_else(|| invalid("the otpauth link's counter isn't a number"))?,
                    );
                }
                "period" if !counts => {
                    period = value
                        .parse()
                        .map_err(|_| invalid("codes must change every 15 to 120 seconds"))?;
                }
                // The issuer and the account are display text of other apps; nothing here is bound to them.
                _ => {}
            }
        }
        let seed = seed.ok_or_else(|| invalid("the otpauth link has no setup key"))?;
        let moving = if counts {
            Moving::Counter(counter.ok_or_else(|| invalid("the otpauth link has no counter"))?)
        } else {
            Moving::Time(period)
        };
        Generator::new(seed, algorithm, digits, moving)
    }

    fn new(seed: Secret, algorithm: Algorithm, digits: u8, moving: Moving) -> Result<Generator> {
        if !SEED_BYTES.contains(&seed.len()) {
            return Err(invalid(
                "the setup key is too short or too long; copy all of it",
            ));
        }
        if !(6..=8).contains(&digits) {
            return Err(invalid("codes must have 6 to 8 digits"));
        }
        if matches!(moving, Moving::Time(p) if !(15..=120).contains(&p)) {
            return Err(invalid("codes must change every 15 to 120 seconds"));
        }
        // A counter at its end has no next code to store.
        if moving == Moving::Counter(u64::MAX) {
            return Err(invalid("the otpauth link's counter is too large"));
        }
        Ok(Generator {
            seed,
            algorithm,
            digits,
            moving,
        })
    }

    /// The code of time step or count `step` (RFC 6238 over RFC 4226's truncation).
    fn code(&self, step: u64) -> Secret {
        fn mac<M: Mac + KeyInit>(seed: &[u8], step: u64) -> Zeroizing<Vec<u8>> {
            // HMAC takes a key of any length: this can't fail.
            let Ok(mut m) = <M as KeyInit>::new_from_slice(seed) else {
                return Zeroizing::default();
            };
            m.update(&step.to_be_bytes());
            Zeroizing::new(m.finalize().into_bytes().to_vec())
        }
        let seed = self.seed.expose();
        let h = match self.algorithm {
            Algorithm::Sha1 => mac::<Hmac<sha1::Sha1>>(seed, step),
            Algorithm::Sha256 => mac::<Hmac<sha2::Sha256>>(seed, step),
            Algorithm::Sha512 => mac::<Hmac<sha2::Sha512>>(seed, step),
        };
        let at = h.last().map_or(0, |b| usize::from(b & 0x0f));
        let word = h
            .get(at..at + 4)
            .map_or(0, |b| u32::from_be_bytes([b[0] & 0x7f, b[1], b[2], b[3]]));
        let digits = usize::from(self.digits);
        Secret::from(format!(
            "{:0digits$}",
            u64::from(word) % 10u64.pow(u32::from(self.digits))
        ))
    }
}

/// Base32 as sites print it: any case, with spaces or dashes between groups, with or without padding.
fn decode_seed(text: &str) -> Result<Secret> {
    let clean = Zeroizing::new(
        text.chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>(),
    );
    let clean = clean.trim_end_matches('=');
    if clean.is_empty() {
        return Err(invalid("enter the setup key or the otpauth link"));
    }
    // Unused bits of the last character are not always zero in the wild.
    let mut spec = data_encoding::BASE32_NOPAD.specification();
    spec.check_trailing_bits = false;
    let encoding = spec
        .encoding()
        .map_err(|_| invalid("the setup key can't be read"))?;
    encoding
        .decode(clean.as_bytes())
        .map(Secret::new)
        .map_err(|_| {
            invalid("this isn't a setup key: it has only the letters A to Z and the digits 2 to 7")
        })
}

/// Where a code may go: always built from the question the server asked, never from what a window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtpDestination<'a> {
    pub user: &'a str,
    pub host: &'a str,
    pub port: u16,
    /// The key the server proved in this connection (`SHA256:…`).
    pub key: &'a str,
    /// That key was already in known_hosts before this connection, neither accepted nor replaced during it.
    pub key_known: bool,
}

/// One row of the index: what a code is for. Display and lookup only; the keychain record decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtpRow {
    pub id: String,
    pub user: String,
    pub host: String,
    pub port: u16,
    /// Seconds a code lasts; 0 for a counter-based one.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub period: u16,
    /// Its codes count up (HOTP). The count itself is in the keychain record.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub counter: bool,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}

impl OtpRow {
    pub fn is_for(&self, user: &str, host: &str, port: u16) -> bool {
        self.user == user && self.host.eq_ignore_ascii_case(host) && self.port == port
    }

    fn validate(&self) -> Result<()> {
        crate::check_id(&self.id)?;
        let text = |s: &str, max: usize| {
            !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
        };
        if !self.id.starts_with("otp-")
            || !text(&self.user, 256)
            || !text(&self.host, 255)
            || self.port == 0
            || (self.counter && self.period != 0)
            || (!self.counter && !(15..=120).contains(&self.period))
        {
            return Err(invalid("a one-time code entry is not valid"));
        }
        Ok(())
    }
}

/// The proof that a person pressed the card's button for this very question. Made in one place of the app; automatic
/// sign-ins, agents and runs on several hosts have no way to come by one (OTP_STORE_R1 M7).
#[derive(Debug)]
pub struct Pressed(());

impl Pressed {
    /// Only from the handler of the button "Fill code".
    pub fn by_a_person() -> Pressed {
        Pressed(())
    }
}

/// Why no code was given.
#[derive(Debug)]
pub enum NoCode {
    /// The record is for another user, host or port.
    OtherDestination,
    /// The host proved a key this code isn't bound to.
    OtherKey,
    /// The host's key was accepted or replaced just now.
    KeyJustTrusted,
    /// The code of this time step was used already, or is about to end: the next one starts at this Unix time.
    Wait(u64),
    Store(Error),
}

struct Record {
    code: Generator,
    user: String,
    host: String,
    port: u16,
    keys: Vec<String>,
}

impl Record {
    fn encode(&self) -> Secret {
        let mut out = Zeroizing::new(Vec::with_capacity(1024));
        out.extend_from_slice(match self.code.moving {
            Moving::Time(_) => MAGIC,
            Moving::Counter(_) => MAGIC_COUNTER,
        });
        out.push(match self.code.algorithm {
            Algorithm::Sha1 => 1,
            Algorithm::Sha256 => 2,
            Algorithm::Sha512 => 3,
        });
        out.push(self.code.digits);
        match self.code.moving {
            Moving::Time(period) => out.extend_from_slice(&period.to_be_bytes()),
            Moving::Counter(next) => out.extend_from_slice(&next.to_be_bytes()),
        }
        push_text(&mut out, &self.user);
        push_text(&mut out, &self.host);
        out.extend_from_slice(&self.port.to_be_bytes());
        out.push(self.keys.len() as u8);
        for k in &self.keys {
            push_text(&mut out, k);
        }
        out.push(self.code.seed.len() as u8);
        out.extend_from_slice(self.code.seed.expose());
        Secret::from_slice(&out)
    }

    fn decode(blob: &Secret) -> Option<Record> {
        let mut r = Reader(blob.expose());
        let magic = r.take(4)?;
        let counts = magic == MAGIC_COUNTER;
        if !counts && magic != MAGIC {
            return None;
        }
        let algorithm = match r.u8()? {
            1 => Algorithm::Sha1,
            2 => Algorithm::Sha256,
            3 => Algorithm::Sha512,
            _ => return None,
        };
        let digits = r.u8()?;
        let moving = if counts {
            Moving::Counter(u64::from_be_bytes(r.take(8)?.try_into().ok()?))
        } else {
            Moving::Time(r.u16()?)
        };
        fn text(r: &mut Reader<'_>) -> Option<String> {
            let n = r.u16()? as usize;
            String::from_utf8(r.take(n)?.to_vec()).ok()
        }
        let (user, host, port) = (text(&mut r)?, text(&mut r)?, r.u16()?);
        let n = usize::from(r.u8()?);
        if !(1..=MAX_KEYS).contains(&n) {
            return None;
        }
        let keys = (0..n).map(|_| text(&mut r)).collect::<Option<Vec<_>>>()?;
        let n = usize::from(r.u8()?);
        let seed = Secret::from_slice(r.take(n)?);
        if !r.0.is_empty() {
            return None;
        }
        Some(Record {
            code: Generator::new(seed, algorithm, digits, moving).ok()?,
            user,
            host,
            port,
            keys,
        })
    }
}

/// The last time step used per code in this app run: no step is ever used twice, in no tab, also when the clock steps
/// back.
fn used_steps() -> std::sync::MutexGuard<'static, HashMap<String, u64>> {
    static USED: std::sync::OnceLock<Mutex<HashMap<String, u64>>> = std::sync::OnceLock::new();
    USED.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// When the next unused code of `id` can be had: `None` = now.
fn next_free(last: Option<u64>, period: u16, now: u64) -> Option<u64> {
    let period = u64::from(period);
    let step = now / period;
    if let Some(last) = last
        && step <= last
    {
        return Some((last + 1).saturating_mul(period));
    }
    (period - now % period < TOO_LATE_SECS).then(|| (step + 1) * period)
}

/// Held while a count is read, stored counted on and used, so that two tabs never get the same code. Never taken by
/// the UI thread: the keychain may be asking the person meanwhile.
fn counting() -> std::sync::MutexGuard<'static, ()> {
    static COUNTING: Mutex<()> = Mutex::new(());
    COUNTING.lock().unwrap_or_else(|p| p.into_inner())
}

/// When the next unused code of `row` can be had (Unix time); `None` = now. Reads no secret.
pub fn available_at(row: &OtpRow, now: u64) -> Option<u64> {
    if row.counter {
        return None;
    }
    next_free(used_steps().get(&row.id).copied(), row.period, now)
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    version: u32,
    #[serde(default, rename = "code")]
    codes: Vec<OtpRow>,
}

fn parse_index(path: &Path, bytes: &[u8]) -> Result<Vec<OtpRow>> {
    let bad = |why: String| Error::Parse(path.to_path_buf(), why);
    if bytes.len() > MAX_FILE_BYTES {
        return Err(bad(format!("file is larger than {MAX_FILE_BYTES} bytes")));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| bad(e.to_string()))?;
    #[derive(Deserialize)]
    struct Version {
        #[serde(default)]
        version: u32,
    }
    let Version { version } = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
    if version > FILE_VERSION {
        return Err(bad(format!(
            "file version {version} is newer than this MyXterm supports ({FILE_VERSION})"
        )));
    }
    let file: File = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
    if file.codes.len() > MAX_CODES {
        return Err(bad(format!("more than {MAX_CODES} one-time codes")));
    }
    let mut seen = std::collections::HashSet::new();
    for c in &file.codes {
        c.validate().map_err(|e| bad(e.to_string()))?;
        if !seen.insert(c.id.as_str()) {
            return Err(bad("the same id twice".into()));
        }
    }
    Ok(file.codes)
}

/// The codes of saved sessions: index in [`FILE_NAME`], records (binding and seed) in `S`.
pub struct OtpStore<S: SecretStore> {
    path: PathBuf,
    rows: Vec<OtpRow>,
    base: Vec<OtpRow>,
    disk: myxterm_paths::store::Fingerprint,
    secrets: S,
}

impl<S: SecretStore> OtpStore<S> {
    /// Reads the index at `path` (no keychain access); a missing file is an empty store, a damaged one an error.
    pub fn load(path: impl Into<PathBuf>, secrets: S) -> Result<OtpStore<S>> {
        let path = path.into();
        let bytes =
            myxterm_paths::store::read_for_load(&path).map_err(|e| Error::Io(path.clone(), e))?;
        let rows = match &bytes {
            Some(b) => parse_index(&path, b)?,
            None => Vec::new(),
        };
        Ok(OtpStore {
            disk: myxterm_paths::store::Fingerprint::of(bytes.as_deref()),
            base: rows.clone(),
            rows,
            path,
            secrets,
        })
    }

    pub fn list(&self) -> &[OtpRow] {
        &self.rows
    }

    /// The code set up for exactly this destination.
    pub fn find(&self, user: &str, host: &str, port: u16) -> Option<&OtpRow> {
        self.rows.iter().find(|r| r.is_for(user, host, port))
    }

    /// Sets up `code` for `user`@`host`:`port`, bound to `keys` (the fingerprints the person was shown). A code already
    /// there for this destination is replaced. The index is written first: a crash in between leaves a row that says so,
    /// never a seed nobody can see.
    pub fn bind(
        &mut self,
        code: Generator,
        user: &str,
        host: &str,
        port: u16,
        keys: &[String],
    ) -> Result<String> {
        if !(1..=MAX_KEYS).contains(&keys.len())
            || keys
                .iter()
                .any(|k| !k.starts_with("SHA256:") || k.len() > 128)
        {
            return Err(invalid("the host's key isn't known"));
        }
        let at = self.rows.iter().position(|r| r.is_for(user, host, port));
        let id = match at {
            Some(i) => self.rows[i].id.clone(),
            None => {
                let mut bytes = [0u8; 8];
                getrandom::fill(&mut bytes)
                    .map_err(|e| Error::Backend(format!("random id: {e}")))?;
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                format!("otp-{hex}")
            }
        };
        let row = OtpRow {
            id: id.clone(),
            user: user.into(),
            host: host.into(),
            port,
            period: match code.moving {
                Moving::Time(period) => period,
                Moving::Counter(_) => 0,
            },
            counter: code.counts(),
        };
        row.validate()?;
        let old = at.map(|i| self.rows[i].clone());
        match at {
            Some(i) => self.rows[i] = row,
            None if self.rows.len() >= MAX_CODES => {
                return Err(invalid("there are too many one-time codes"));
            }
            None => self.rows.push(row),
        }
        // Only this row goes back: saving may have taken in rows another MyXterm process added (OTP_STORE_R2 S1).
        let undo = |s: &mut Self| {
            let at = s.rows.iter().position(|r| r.id == id);
            match (at, &old) {
                (Some(i), Some(old)) => s.rows[i] = old.clone(),
                (Some(i), None) => drop(s.rows.remove(i)),
                (None, _) => {}
            }
        };
        if let Err(e) = self.save() {
            undo(self);
            return Err(e);
        }
        let record = Record {
            code,
            user: user.into(),
            host: host.into(),
            port,
            keys: keys.to_vec(),
        };
        if let Err(e) = self.secrets.set(&id, &record.encode()) {
            undo(self);
            let _ = self.save();
            return Err(e);
        }
        Ok(id)
    }

    /// Removes a code: the seed first, so that a refusal of the keychain leaves the row to try again with.
    pub fn remove(&mut self, id: &str) -> Result<bool> {
        let Some(at) = self.rows.iter().position(|r| r.id == id) else {
            return Ok(false);
        };
        self.secrets.delete(id)?;
        let row = self.rows.remove(at);
        if let Err(e) = self.save() {
            self.rows.insert(at.min(self.rows.len()), row);
            return Err(e);
        }
        Ok(true)
    }

    /// One code of `id`, for exactly `to`, at Unix time `now`. The binding is read from the keychain record, once, and
    /// everything must match. Blocks on the keychain.
    pub fn release_code(
        &self,
        id: &str,
        to: &OtpDestination<'_>,
        now: u64,
        _: Pressed,
    ) -> std::result::Result<Secret, NoCode> {
        if !to.key_known {
            return Err(NoCode::KeyJustTrusted);
        }
        let row = self
            .rows
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| NoCode::Store(Error::NotFound(id.into())))?;
        if !row.is_for(to.user, to.host, to.port) {
            return Err(NoCode::OtherDestination);
        }
        let counting = row.counter.then(counting);
        let blob = self
            .secrets
            .get(id)
            .map_err(NoCode::Store)?
            .ok_or_else(|| NoCode::Store(Error::MissingSecret(id.into())))?;
        let malformed = || {
            NoCode::Store(Error::Backend(format!(
                "keychain record for `{id}` is malformed"
            )))
        };
        let mut rec = Record::decode(&blob).ok_or_else(malformed)?;
        if rec.user != to.user || !rec.host.eq_ignore_ascii_case(to.host) || rec.port != to.port {
            return Err(NoCode::OtherDestination);
        }
        if !rec.keys.iter().any(|k| k == to.key) {
            return Err(NoCode::OtherKey);
        }
        match rec.code.moving {
            Moving::Time(period) => {
                let mut used = used_steps();
                if let Some(at) = next_free(used.get(id).copied(), period, now) {
                    return Err(NoCode::Wait(at));
                }
                let step = now / u64::from(period);
                used.insert(id.into(), step);
                Ok(rec.code.code(step))
            }
            // The index says it is time-based: nobody holds the lock.
            Moving::Counter(_) if counting.is_none() => Err(malformed()),
            Moving::Counter(count) => {
                // Counted on in the keychain first: a crash or a refusal costs a code, and none is ever used twice.
                rec.code.moving = Moving::Counter(count.checked_add(1).ok_or_else(malformed)?);
                self.secrets.set(id, &rec.encode()).map_err(NoCode::Store)?;
                Ok(rec.code.code(count))
            }
        }
    }

    fn save(&mut self) -> Result<()> {
        let path = self.path.clone();
        let mut merged = None;
        let disk = myxterm_paths::store::save_checked(&self.path, self.disk, true, |on_disk| {
            use myxterm_paths::store::OnDisk;
            let rows = match on_disk {
                OnDisk::Unchanged | OnDisk::Changed(None) => self.rows.clone(),
                OnDisk::Changed(Some(b)) => {
                    let theirs = parse_index(&path, &b)?;
                    myxterm_paths::store::merge_keyed(&self.base, &self.rows, &theirs, |r| {
                        r.id.as_str()
                    })
                    .map_err(|_| {
                        invalid("this one-time code was also changed in another MyXterm window; nothing was saved here")
                    })?
                }
            };
            let file = File {
                version: if rows.iter().any(|r| r.counter) {
                    FILE_VERSION
                } else {
                    1
                },
                codes: rows.clone(),
            };
            let text = toml::to_string_pretty(&file)
                .map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            merged = Some(rows);
            Ok::<_, Error>(
                format!("# MyXterm one-time codes: which sign-ins have one. The setup keys and what they are bound to are in the OS keychain.\n\n{text}")
                    .into_bytes(),
            )
        })?;
        self.rows = merged.unwrap_or_default();
        self.base = self.rows.clone();
        self.disk = disk;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStore;

    fn totp(seed: &[u8], a: Algorithm, digits: u8) -> Generator {
        Generator::new(Secret::from_slice(seed), a, digits, Moving::Time(30)).expect("totp")
    }

    fn text(s: &Secret) -> String {
        String::from_utf8(s.expose().to_vec()).expect("digits")
    }

    #[test]
    fn rfc_6238_vectors() {
        let s1 = b"12345678901234567890";
        let s256 = b"12345678901234567890123456789012";
        let s512 = b"1234567890123456789012345678901234567890123456789012345678901234";
        for (time, a, b, c) in [
            (59u64, "94287082", "46119246", "90693936"),
            (1_111_111_109, "07081804", "68084774", "25091201"),
            (1_111_111_111, "14050471", "67062674", "99943326"),
            (1_234_567_890, "89005924", "91819424", "93441116"),
            (2_000_000_000, "69279037", "90698825", "38618901"),
            (20_000_000_000, "65353130", "77737706", "47863826"),
        ] {
            let step = time / 30;
            assert_eq!(text(&totp(s1, Algorithm::Sha1, 8).code(step)), a);
            assert_eq!(text(&totp(s256, Algorithm::Sha256, 8).code(step)), b);
            assert_eq!(text(&totp(s512, Algorithm::Sha512, 8).code(step)), c);
        }
    }

    /// RFC 4226, appendix D.
    #[test]
    fn rfc_4226_vectors() {
        let g = totp(b"12345678901234567890", Algorithm::Sha1, 6);
        let codes: Vec<String> = (0..10).map(|n| text(&g.code(n))).collect();
        assert_eq!(
            codes,
            [
                "755224", "287082", "359152", "969429", "338314", "254676", "287922", "162583",
                "399871", "520489"
            ]
        );
    }

    /// OTP-002: each count is stored before its code is given, and used once, by whatever process.
    #[test]
    fn a_counter_goes_on_and_never_back() {
        let (d, secrets) = (dir(), MemoryStore::new());
        let p = d.join(FILE_NAME);
        let link = format!("otpauth://hotp/Lab:ops?secret={KEY}&counter=3");
        let mut s = OtpStore::load(&p, &secrets).expect("load");
        bound(&d, &secrets);
        let mut s2 = OtpStore::load(&p, &secrets).expect("load");
        let version = |v: u32| {
            let text = std::fs::read_to_string(&p).expect("index");
            assert!(text.contains(&format!("version = {v}\n")), "{text}");
        };
        version(1);
        let code = Generator::parse(&link).expect("link");
        assert!(code.counts());
        let id = s2
            .bind(code, "ops", "count.example", 22, &[HOST_KEY.into()])
            .expect("bind");
        version(2);
        let to = OtpDestination {
            host: "count.example",
            ..to(HOST_KEY)
        };
        s = OtpStore::load(&p, &secrets).unwrap_or(s);
        let row = s.find("ops", "count.example", 22).expect("row").clone();
        assert!(row.counter && row.period == 0);
        assert_eq!(available_at(&row, 59), None, "no time to wait for");
        let ask = |s: &OtpStore<&MemoryStore>| {
            text(
                &s.release_code(&id, &to, 59, Pressed::by_a_person())
                    .expect("code"),
            )
        };
        assert_eq!([ask(&s), ask(&s2), ask(&s)], ["969429", "338314", "254676"]);
        // Another host gets none, and nothing is counted for it.
        let wrong = OtpDestination { user: "root", ..to };
        assert!(matches!(
            s.release_code(&id, &wrong, 59, Pressed::by_a_person()),
            Err(NoCode::OtherDestination)
        ));
        assert_eq!(ask(&s), "287922");
        // An index that calls it time-based gets no code out of it.
        let edited = std::fs::read_to_string(&p)
            .expect("index")
            .replace("counter = true", "period = 30");
        std::fs::write(&p, edited).expect("write");
        let s = OtpStore::load(&p, &secrets).expect("load");
        assert!(matches!(
            s.release_code(&id, &to, 59, Pressed::by_a_person()),
            Err(NoCode::Store(_))
        ));
        let _ = std::fs::remove_dir_all(d);
    }

    /// The keychain doesn't take the new count: no code, or the next one would be the same.
    #[test]
    fn a_count_that_cant_be_stored_gives_no_code() {
        struct ReadOnly<'a>(&'a MemoryStore);
        impl SecretStore for ReadOnly<'_> {
            fn set(&self, _: &str, _: &Secret) -> Result<()> {
                Err(Error::Unsupported)
            }
            fn get(&self, id: &str) -> Result<Option<Secret>> {
                self.0.get(id)
            }
            fn delete(&self, id: &str) -> Result<bool> {
                self.0.delete(id)
            }
        }
        let (d, secrets) = (dir(), MemoryStore::new());
        let p = d.join(FILE_NAME);
        let code = Generator::parse(&format!("otpauth://hotp/x?secret={KEY}&counter=0"));
        let id = OtpStore::load(&p, &secrets)
            .expect("load")
            .bind(
                code.expect("link"),
                "ops",
                "gate.example",
                22,
                &[HOST_KEY.into()],
            )
            .expect("bind");
        let s = OtpStore::load(&p, ReadOnly(&secrets)).expect("load");
        assert!(matches!(
            s.release_code(&id, &to(HOST_KEY), 59, Pressed::by_a_person()),
            Err(NoCode::Store(_))
        ));
        let _ = std::fs::remove_dir_all(d);
    }

    const KEY: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn links_and_keys_as_sites_show_them() {
        for ok in [
            KEY.to_string(),
            "gezd gnbv gy3t qojq gezd gnbv gy3t qojq".into(),
            format!(" {KEY}== "),
            format!("otpauth://totp/Lab:ops?secret={KEY}&issuer=Lab"),
            format!("OTPAUTH://TOTP/x?SECRET={KEY}%3D&algorithm=sha1&digits=6&period=30#f"),
        ] {
            let t = Generator::parse(&ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
            assert_eq!(t.seed.expose(), b"12345678901234567890", "{ok}");
            assert_eq!((t.digits, t.moving), (6, Moving::Time(30)));
        }
        let t = Generator::parse(&format!(
            "otpauth://totp/x?secret={KEY}&algorithm=SHA512&digits=8&period=60"
        ))
        .expect("all settings");
        assert_eq!(
            (t.algorithm, t.digits, t.moving),
            (Algorithm::Sha512, 8, Moving::Time(60))
        );
        let t = Generator::parse(&format!(
            "otpauth://hotp/x?secret={KEY}&counter=41&digits=8&period=1"
        ))
        .expect("a counter");
        assert_eq!((t.digits, t.moving), (8, Moving::Counter(41)));
    }

    #[test]
    fn what_is_refused_is_never_repeated() {
        let long = "A".repeat(MAX_INPUT + 1);
        for bad in [
            "",
            "SECRETWORD1",
            "SECRETW",
            &long,
            "otpauth://totp/SECRETW",
            "otpauth://totp/x?issuer=SECRETW",
            "otpauth://hotp/x?secret=GEZDGNBVGY3TQOJQSECRETW",
            "otpauth://hotp/x?secret=GEZDGNBVGY3TQOJQ&counter=SECRETW",
            "otpauth://hotp/x?secret=GEZDGNBVGY3TQOJQ&counter=-1",
            "otpauth://hotp/x?secret=GEZDGNBVGY3TQOJQ&counter=18446744073709551615",
            "otpauth://steam/x?secret=GEZDGNBVGY3TQOJQ",
            "otpauth://totp/x?secret=GEZDGNBVGY3TQOJQSECRETW&secret=GEZDGNBVGY3TQOJQ",
            "otpauth://totp/x?secret=GEZDGNBVGY3TQOJQ&digits=SECRETW",
            "otpauth://totp/x?secret=GEZDGNBVGY3TQOJQ&digits=5",
            "otpauth://totp/x?secret=GEZDGNBVGY3TQOJQ&period=5",
            "otpauth://totp/x?secret=GEZDGNBVGY3TQOJQ&algorithm=SECRETW",
            "otpauth://totp/x?secret=%FF%FE",
            "otpauth-migration://offline?data=SECRETW",
            "пароль",
        ] {
            let e = Generator::parse(bad).expect_err(bad).to_string();
            assert!(!e.contains("SECRETW") && !e.contains("GEZD"), "{e}");
        }
        assert!(!format!("{:?}", Generator::parse(KEY)).contains("12345"));
    }

    fn dir() -> PathBuf {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).expect("random");
        let d = std::env::temp_dir().join(format!("mx-otp-{:x}", u64::from_le_bytes(b)));
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    const HOST_KEY: &str = "SHA256:abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";

    fn to(key: &str) -> OtpDestination<'_> {
        OtpDestination {
            user: "ops",
            host: "gate.example",
            port: 22,
            key,
            key_known: true,
        }
    }

    fn bound(d: &Path, secrets: &MemoryStore) -> String {
        let mut s = OtpStore::load(d.join(FILE_NAME), secrets).expect("load");
        s.bind(
            Generator::parse(KEY).expect("key"),
            "ops",
            "gate.example",
            22,
            &[HOST_KEY.into()],
        )
        .expect("bind")
    }

    #[test]
    fn a_code_goes_only_where_it_was_bound_and_each_step_once() {
        let (d, secrets) = (dir(), MemoryStore::new());
        let id = bound(&d, &secrets);
        let index = std::fs::read_to_string(d.join(FILE_NAME)).expect("index");
        assert!(
            !index.contains(KEY) && !index.contains("SHA256:"),
            "{index}"
        );
        let s = OtpStore::load(d.join(FILE_NAME), &secrets).expect("load");
        let ask =
            |to: &OtpDestination<'_>, now| s.release_code(&id, to, now, Pressed::by_a_person());
        let ok = to(HOST_KEY);
        for wrong in [
            OtpDestination { user: "root", ..ok },
            OtpDestination {
                host: "gate2.example",
                ..ok
            },
            OtpDestination { port: 2222, ..ok },
        ] {
            assert!(matches!(ask(&wrong, 59), Err(NoCode::OtherDestination)));
        }
        assert!(matches!(
            ask(&to("SHA256:other"), 59),
            Err(NoCode::OtherKey)
        ));
        let fresh = OtpDestination {
            key_known: false,
            ..ok
        };
        assert!(matches!(ask(&fresh, 59), Err(NoCode::KeyJustTrusted)));

        // 59 is the last second of its step: too late to send.
        assert!(matches!(ask(&ok, 59), Err(NoCode::Wait(60))));
        assert_eq!(text(&ask(&ok, 57).expect("code")), "287082");
        assert!(
            matches!(ask(&ok, 58), Err(NoCode::Wait(60))),
            "used, in whatever tab"
        );
        let row = s.find("ops", "gate.example", 22).expect("row");
        assert_eq!(available_at(row, 58), Some(60));
        assert_eq!(available_at(row, 61), None);
        ask(&ok, 61).expect("the next step");
        assert!(
            matches!(ask(&ok, 31), Err(NoCode::Wait(90))),
            "the clock stepped back: an old step isn't used again"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    /// The index is only text on disk: pointing a row elsewhere changes nothing.
    #[test]
    fn the_record_decides_not_the_index() {
        let (d, secrets) = (dir(), MemoryStore::new());
        let id = bound(&d, &secrets);
        let p = d.join(FILE_NAME);
        let edited = std::fs::read_to_string(&p)
            .expect("index")
            .replace("gate.example", "evil.example");
        std::fs::write(&p, edited).expect("write");
        let s = OtpStore::load(&p, &secrets).expect("load");
        let evil = OtpDestination {
            host: "evil.example",
            ..to(HOST_KEY)
        };
        assert!(matches!(
            s.release_code(&id, &evil, 1000, Pressed::by_a_person()),
            Err(NoCode::OtherDestination)
        ));
        let _ = std::fs::remove_dir_all(d);
    }

    /// OTP_STORE_R2 S1: the keychain refuses while another process added a code: only the refused one goes.
    #[test]
    fn a_refused_code_takes_no_other_row_with_it() {
        struct Refuses<'a>(&'a MemoryStore);
        impl SecretStore for Refuses<'_> {
            fn set(&self, _: &str, _: &Secret) -> Result<()> {
                Err(Error::Unsupported)
            }
            fn get(&self, id: &str) -> Result<Option<Secret>> {
                self.0.get(id)
            }
            fn delete(&self, id: &str) -> Result<bool> {
                self.0.delete(id)
            }
        }
        let (d, secrets) = (dir(), MemoryStore::new());
        let p = d.join(FILE_NAME);
        let mut mine = OtpStore::load(&p, Refuses(&secrets)).expect("load");
        let theirs = bound(&d, &secrets);
        let totp = Generator::parse(KEY).expect("key");
        assert!(
            mine.bind(totp, "a", "b", 22, &[HOST_KEY.into()]).is_err(),
            "the keychain says no"
        );
        let now = OtpStore::load(&p, &secrets).expect("load");
        let ids: Vec<&str> = now.list().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, [theirs.as_str()]);
        let _ = std::fs::remove_dir_all(d);
    }

    /// OTP_STORE_R1 M2: a key passphrase never goes to a server as a password.
    #[test]
    fn a_key_passphrase_is_not_released_to_a_server() {
        let (d, secrets) = (dir(), MemoryStore::new());
        let mut s = crate::CredentialStore::load(d.join("c.toml"), &secrets).expect("load");
        let mut add = |kind| {
            s.add(
                crate::Credential::new("x", kind),
                &Secret::from("p".to_string()),
            )
            .expect("add")
        };
        let (phrase, password) = (add(crate::Kind::KeyPassphrase), add(crate::Kind::Password));
        let e = s.release_for_host(&phrase, "h").expect_err("refused");
        assert!(e.to_string().contains("never sent to a server"), "{e}");
        assert!(s.release_for_host(&password, "h").is_ok());
        let _ = std::fs::remove_dir_all(d);
    }

    /// OTP_STORE_R1 M2: whatever the credentials index says, a seed is not a password.
    #[test]
    fn no_password_path_reads_a_seed() {
        let (d, secrets) = (dir(), MemoryStore::new());
        let id = bound(&d, &secrets);
        let p = d.join("credentials.toml");
        std::fs::write(
            &p,
            format!(
                "version = 1\n\n[[credential]]\nid = \"{id}\"\nlabel = \"x\"\nkind = \"password\"\n"
            ),
        )
        .expect("write");
        let s = crate::CredentialStore::load(&p, &secrets).expect("load");
        assert!(s.get(&id).is_some());
        let e = s.release_for_host(&id, "gate.example").expect_err("a seed");
        assert!(e.to_string().contains("unknown format"), "{e}");
        assert!(s.secret(&id).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn replacing_keeps_one_entry_and_removing_takes_the_seed() {
        let (d, secrets) = (dir(), MemoryStore::new());
        let id = bound(&d, &secrets);
        assert_eq!(bound(&d, &secrets), id);
        assert_eq!(secrets.len(), 1);
        let mut s = OtpStore::load(d.join(FILE_NAME), &secrets).expect("load");
        assert_eq!(s.list().len(), 1);
        assert!(s.remove(&id).expect("remove"));
        assert!(!s.remove(&id).expect("gone"));
        assert!(secrets.is_empty());
        assert!(
            OtpStore::load(d.join(FILE_NAME), &secrets)
                .expect("load")
                .list()
                .is_empty()
        );
        // No store of the system: nothing is kept anywhere.
        let mut s = OtpStore::load(d.join(FILE_NAME), crate::Unsupported).expect("load");
        let totp = Generator::parse(KEY).expect("key");
        assert!(s.bind(totp, "a", "b", 22, &[HOST_KEY.into()]).is_err());
        assert!(s.list().is_empty());
        let totp = Generator::parse(KEY).expect("key");
        assert!(s.bind(totp, "a", "b", 22, &[]).is_err(), "no key known");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn damaged_records_are_refused_without_a_panic() {
        let counter = format!("otpauth://hotp/x?secret={KEY}&counter=7");
        for code in [KEY, counter.as_str()] {
            let rec = Record {
                code: Generator::parse(code).expect("key"),
                user: "ops".into(),
                host: "h".into(),
                port: 22,
                keys: vec![HOST_KEY.into()],
            };
            let blob = rec.encode();
            let back = Record::decode(&blob).expect("a record");
            assert_eq!(back.code.moving, rec.code.moving);
            for n in 0..blob.len() {
                assert!(Record::decode(&Secret::from_slice(&blob.expose()[..n])).is_none());
                let mut b = blob.expose().to_vec();
                b[n] ^= 0xff;
                let _ = Record::decode(&Secret::new(b));
            }
        }
    }
}
