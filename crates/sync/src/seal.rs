//! Encryption: `myxterm-vault-format` as it is, and the passphrase MyXterm makes (ADR-0019).
//!
//! All computers share one data key; each seals its own payload with it. No key derivation at a normal start: the data key is
//! in the OS keychain ([`Secrets`]), the key slot that is needed for writing in [`Keys::slot`].

use crate::record::{BadPayload, Payload};
use myxterm_vault_format as vf;
use zeroize::Zeroizing;

/// Largest file that is read or written (S6).
pub const MAX_FILE: u64 = 16 << 20;
/// Most key derivations when a passphrase is tried (M12).
pub const MAX_TRIES: usize = 3;
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 24;

/// 120 random bits as 24 characters, in groups of four.
/// The cost of a key derivation for a new passphrase, measured on this computer. It uses little memory, so that a weak
/// computer can join as well; the strength is in the passphrase, which nobody has made up (M11).
pub fn cost() -> vf::KdfParams {
    let start = std::time::Instant::now();
    match vf::kdf_probe(&vf::KdfParams::LOW_MEMORY) {
        Ok(()) => vf::KdfParams::LOW_MEMORY.calibrated(start.elapsed()),
        Err(_) => vf::KdfParams::LOW_MEMORY,
    }
}

pub fn new_passphrase() -> Result<Zeroizing<String>, String> {
    let mut b = Zeroizing::new([0u8; LENGTH]);
    getrandom::fill(&mut b[..]).map_err(|e| e.to_string())?;
    let mut out = Zeroizing::new(String::with_capacity(LENGTH + 5));
    for (n, x) in b.iter().enumerate() {
        if n > 0 && n % 4 == 0 {
            out.push('-');
        }
        out.push(char::from(LETTERS[usize::from(x & 31)]));
    }
    Ok(out)
}

/// A typed passphrase in the form [`new_passphrase`] makes: any case, spaces and dashes, `O` for zero, `I` and `L` for one.
/// `None` when it can't be one, so nobody waits for a key derivation after a typing error.
pub fn clean_passphrase(typed: &str) -> Option<Zeroizing<String>> {
    let mut out = Zeroizing::new(String::with_capacity(LENGTH + 5));
    let mut n = 0;
    for c in typed.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if n == LENGTH || !u8::try_from(c).is_ok_and(|b| LETTERS.contains(&b)) {
            return None;
        }
        if n > 0 && n % 4 == 0 {
            out.push('-');
        }
        out.push(c);
        n += 1;
    }
    (n == LENGTH).then_some(out)
}

/// What the OS keychain holds: the data key, and the passphrase to show it again (M11).
pub struct Secrets {
    pub data_key: Zeroizing<[u8; 32]>,
    pub passphrase: Zeroizing<String>,
}

impl Secrets {
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut b = Zeroizing::new(Vec::with_capacity(33 + self.passphrase.len()));
        b.push(1);
        b.extend_from_slice(&self.data_key[..]);
        b.extend_from_slice(self.passphrase.as_bytes());
        b
    }

    pub fn parse(b: &[u8]) -> Option<Secrets> {
        let rest = b.strip_prefix(&[1])?;
        let (key, pass) = rest.split_at_checked(32)?;
        let mut data_key = Zeroizing::new([0u8; 32]);
        data_key.copy_from_slice(key);
        Some(Secrets {
            data_key,
            passphrase: clean_passphrase(std::str::from_utf8(pass).ok()?)?,
        })
    }
}

/// Why a file of the folder couldn't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// Half-written or damaged.
    Damaged,
    /// Under another key: the passphrase was changed, or it isn't ours. The key id.
    OtherKey([u8; 16]),
    /// Needs a newer MyXterm.
    Newer,
    /// Opens, and breaks a limit.
    Refused,
}

/// The unlocked key of the folder.
pub struct Keys {
    unlocked: vf::Unlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinError {
    /// None of the files opens with it.
    WrongPassphrase,
    /// No file that could be tried.
    NoFile,
    Cancelled,
}

impl Keys {
    /// A new key for an empty folder.
    pub fn create(passphrase: &str, kdf: vf::KdfParams) -> Result<Keys, String> {
        let (_, unlocked) =
            vf::create(passphrase, kdf, &mut vf::OsRng).map_err(|e| e.to_string())?;
        Ok(Keys { unlocked })
    }

    /// Finds the key with a typed passphrase. `files`: newest first. `go`: called before each derivation with its number and
    /// how many there are at most; false cancels. Files that need the same derivation are tried once, at most
    /// [`MAX_TRIES`] in all (M12), and none with parameters above what MyXterm writes.
    pub fn join(
        files: &[Vec<u8>],
        passphrase: &str,
        go: &mut dyn FnMut(usize, usize) -> bool,
    ) -> Result<Keys, JoinError> {
        let limits = join_limits();
        let mut groups: Vec<(&[u8], vf::Info)> = Vec::new();
        for f in files {
            let Ok(info) = vf::peek(f) else { continue };
            let above = info.kdf.m_kib() > MAX_M_KIB || info.kdf.t() > MAX_T || info.kdf.p() > 1;
            let known = groups
                .iter()
                .any(|(_, g)| (g.key_id, g.salt, g.kdf) == (info.key_id, info.salt, info.kdf));
            if !above && !known && groups.len() < MAX_TRIES {
                groups.push((f, info));
            }
        }
        if groups.is_empty() {
            return Err(JoinError::NoFile);
        }
        let of = groups.len();
        for (n, (f, _)) in groups.into_iter().enumerate() {
            if !go(n + 1, of) {
                return Err(JoinError::Cancelled);
            }
            if let Ok((unlocked, _)) = vf::open_with_limits(f, passphrase, &limits) {
                return Ok(Keys { unlocked });
            }
        }
        Err(JoinError::WrongPassphrase)
    }

    /// The key from the keychain and the slot from the profile.
    pub fn from_slot(slot: &[u8], data_key: &[u8; 32]) -> Result<Keys, String> {
        let (unlocked, _) = vf::open_with_data_key(slot, data_key).map_err(|e| e.to_string())?;
        Ok(Keys { unlocked })
    }

    /// A file without content that carries the key slot, for the profile.
    pub fn slot(&mut self) -> Result<Vec<u8>, String> {
        self.seal(&[])
    }

    pub fn data_key(&self) -> Zeroizing<[u8; 32]> {
        self.unlocked.data_key()
    }

    pub fn key_id(&self) -> [u8; 16] {
        self.unlocked.info().key_id
    }

    /// A new data key under a new passphrase. Files under the old one can't be read any more.
    pub fn rekey(&mut self, passphrase: &str, kdf: vf::KdfParams) -> Result<(), String> {
        (self.unlocked)
            .rekey(passphrase, kdf, &[], &mut vf::OsRng)
            .map(drop)
            .map_err(|e| e.to_string())
    }

    pub fn seal(&mut self, payload: &[u8]) -> Result<Vec<u8>, String> {
        let b = (self.unlocked)
            .seal(payload, &mut vf::OsRng)
            .map_err(|e| e.to_string())?;
        if b.len() as u64 > MAX_FILE {
            return Err("the synced data is larger than 16 MB".to_owned());
        }
        Ok(b)
    }

    /// The key of the picture files' names: made from the data key with a label of its own, never the data key itself.
    pub(crate) fn name_key(&self) -> Zeroizing<[u8; 32]> {
        let mut out = Zeroizing::new([0u8; 32]);
        // The data key is 32 random bytes, so nothing has to be extracted. 32 bytes are never too many to ask for.
        if let Ok(h) = hkdf::Hkdf::<sha2::Sha256>::from_prk(&self.data_key()[..]) {
            let _ = h.expand(b"myxterm sync: names of pictures, 1", &mut out[..]);
        }
        out
    }

    /// The content of a file that isn't a computer's.
    pub(crate) fn open_bytes(&self, file: &[u8]) -> Option<vf::Payload> {
        self.unlocked.read(file).ok()
    }

    pub fn read(&self, file: &[u8]) -> Result<Payload, Unread> {
        let bytes = self.unlocked.read(file).map_err(|e| match e {
            vf::Error::OtherVault | vf::Error::StaleKey => {
                vf::peek(file).map_or(Unread::Damaged, |i| Unread::OtherKey(i.key_id))
            }
            _ => Unread::Damaged,
        })?;
        Payload::parse(&bytes).map_err(|e| match e {
            BadPayload::Newer => Unread::Newer,
            BadPayload::Refused => Unread::Refused,
        })
    }
}

/// The most memory and passes MyXterm ever writes (`KdfParams::for_total_memory`, `calibrated`).
const MAX_M_KIB: u32 = 256 * 1024;
const MAX_T: u32 = 10;

fn join_limits() -> vf::Limits {
    vf::Limits {
        max_m_kib: MAX_M_KIB,
        max_t: MAX_T,
        max_p: 1,
        ..vf::Limits::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kdf(m: u32, t: u32) -> vf::KdfParams {
        vf::KdfParams::insecure_for_tests(m, t, 1)
    }

    #[test]
    fn a_passphrase_survives_being_typed() {
        let p = new_passphrase().expect("random");
        assert_eq!(p.len(), 29);
        assert_eq!(clean_passphrase(&p).as_deref(), Some(&*p));
        let typed = format!(
            "  {} ",
            p.to_lowercase()
                .replace('-', " ")
                .replace('0', "o")
                .replace('1', "l")
        );
        assert_eq!(clean_passphrase(&typed).as_deref(), Some(&*p));
        for bad in [
            "",
            "password",
            &p[..28],
            &format!("{}U", &p[..28]),
            &format!("{}0", *p),
        ] {
            assert!(clean_passphrase(bad).is_none(), "{bad}");
        }
        let s = Secrets {
            data_key: Zeroizing::new([7; 32]),
            passphrase: p.clone(),
        };
        let back = Secrets::parse(&s.to_bytes()).expect("parse");
        assert_eq!((back.data_key, back.passphrase), (s.data_key, p));
        assert!(Secrets::parse(b"\x01short").is_none());
    }

    /// M12: files that anybody with the folder can put there don't make a person wait for minutes.
    #[test]
    fn few_key_derivations_however_many_files() {
        let pass = new_passphrase().expect("random");
        let mut good = Keys::create(&pass, kdf(64, 1)).expect("create");
        let mut files: Vec<Vec<u8>> = Vec::new();
        let mut tried = Vec::new();
        let mut join = |files: &[Vec<u8>]| {
            tried.clear();
            let r = Keys::join(files, &pass, &mut |n, of| {
                tried.push((n, of));
                true
            });
            (r.map(|_| ()), tried.len())
        };
        // Ten computers under one key: one derivation.
        for _ in 0..10 {
            files.push(good.seal(b"x").expect("seal"));
        }
        assert_eq!(join(&files), (Ok(()), 1));
        // A flood of others, each with a salt of its own, newest first.
        let other = |_| {
            let p = new_passphrase().expect("random");
            Keys::create(&p, kdf(64, 1))
                .expect("create")
                .slot()
                .expect("slot")
        };
        let flood: Vec<Vec<u8>> = (0..40).map(other).collect();
        assert_eq!(join(&flood), (Err(JoinError::WrongPassphrase), MAX_TRIES));
        // Many files of one other computer count as one try, so they don't hide the good one.
        let mut stranger =
            Keys::create(&new_passphrase().expect("random"), kdf(64, 1)).expect("create");
        let mut mixed: Vec<Vec<u8>> = (0..6).map(|_| stranger.seal(b"x").expect("seal")).collect();
        mixed.push(files[0].clone());
        assert_eq!(join(&mixed), (Ok(()), 2));
        // More memory or passes than MyXterm ever writes: not tried at all.
        let dear = Keys::create(&pass, kdf(64, 11))
            .expect("create")
            .slot()
            .expect("slot");
        assert_eq!(join(&[dear]), (Err(JoinError::NoFile), 0));
        assert_eq!(
            join(&[b"MYXVAULT nonsense".to_vec()]),
            (Err(JoinError::NoFile), 0)
        );
        let r = Keys::join(&files, &pass, &mut |_, _| false);
        assert_eq!(r.err(), Some(JoinError::Cancelled));
    }

    #[test]
    fn a_vault_is_no_sync_file() {
        let pass = new_passphrase().expect("random");
        let mut k = Keys::create(&pass, kdf(64, 1)).expect("create");
        // Under our own key, but not one of our payloads (S5).
        let f = k.seal(b"{\"records\":{}}").expect("seal");
        assert_eq!(k.read(&f).err(), Some(Unread::Refused));
        let (vault, _) = vf::create("master password", kdf(64, 1), &mut vf::OsRng).expect("vault");
        assert!(matches!(k.read(&vault), Err(Unread::OtherKey(_))));
        assert!(matches!(k.read(b"short"), Err(Unread::Damaged)));
    }
}
