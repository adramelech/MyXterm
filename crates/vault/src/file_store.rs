//! The encrypted vault file as a [`SecretStore`] (VAULT-002, ADR-0008): `myxterm-vault-format` on disk, with a lock.
//!
//! One file holds one table, credential id to secret bytes, encrypted as a whole. While the vault is open only its data
//! key stays in memory: every [`SecretStore::get`] reads and decrypts the file and wipes the table again.
//!
//! - **Writes** go through [`myxterm_paths::store`] (private temp file, sync, rename, writers' lock). Each write reads the
//!   file again under that lock and changes one entry of what is there, so another MyXterm's change is never lost.
//! - **`.bak`** is the version before the last write. When a secret is deleted or the password changes, it is
//!   replaced by the new version, so that it doesn't keep what the person just took away.
//! - **An older file** than the one last seen here (a restored backup, a synced folder) is told apart: nothing is
//!   read from it or written to it until the person agrees ([`VaultFile::accept_older`]).
//! - **[`VaultFile::lock`]** never waits for a running read or write. That call ends within its own file access and the
//!   key is wiped with it; a secret it read is not handed out any more.
//!
//! Never a fallback: a missing, damaged or locked vault is an error, and nothing looks in the OS store instead.
//! [`VaultFile::create`], [`VaultFile::unlock`], [`VaultFile::change_password`] and [`VaultFile::restore_backup`] run the
//! key derivation (half a second and up to 256 MiB): never on the UI thread.

use crate::{Error, Result, Secret, SecretStore, check_id, check_secret};
use myxterm_paths::store::{self, Fingerprint, OnDisk};
use myxterm_vault_format as vf;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use zeroize::Zeroizing;

/// The vault's file name in [`myxterm_paths::Layout::vault_dir`].
pub const FILE_NAME: &str = "passwords.myxvault";
/// Shortest master password, in characters.
pub const MIN_PASSWORD_CHARS: usize = 12;
/// How often a password change starts again because another MyXterm wrote meanwhile.
const TRIES: usize = 3;

/// The random id of a vault; kept across password changes.
pub type VaultId = [u8; 16];

/// Why the vault file gave or took nothing. None of them holds a secret, its length or a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The vault is locked: the person unlocks it with the master password.
    Locked,
    /// There is no vault file.
    Missing,
    /// The vault file is gone but its backup is there (an interrupted write, or somebody removed it).
    OnlyBackup,
    /// [`VaultFile::create`]: there is a vault file already.
    Exists,
    NotAVault,
    Damaged,
    WrongPassword,
    /// Written by a newer MyXterm. Never rewritten.
    Newer,
    /// The file asks for more memory or time than any MyXterm would (refused before any memory is taken).
    KdfRefused,
    /// The file asks for more than MyXterm itself ever writes: the person is asked first.
    KdfHeavy {
        mib: u32,
        passes: u32,
    },
    TooLarge,
    /// The file is another vault than the one these logins were saved in.
    OtherVault,
    /// The master password was changed elsewhere since this vault was unlocked: unlock it again.
    Rekeyed,
    /// The file is an older version than the one last seen on this computer.
    Older {
        seen: u64,
        file: u64,
    },
    Password(PasswordProblem),
    /// No memory for the key derivation.
    NoMemory,
    /// Another MyXterm kept writing the file.
    Busy,
    /// The system gave no random numbers, or a counter ran out.
    Internal,
}

/// What is wrong with a new master password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordProblem {
    /// Fewer than [`MIN_PASSWORD_CHARS`] characters.
    TooShort,
    TooLong,
    /// A few characters repeated, a run of the keyboard or the alphabet, or a well-known password.
    TooSimple,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Problem::Locked => "the vault is locked",
            Problem::Missing => "the vault file is missing",
            Problem::OnlyBackup => "the vault file is missing; its backup is there",
            Problem::Exists => "there is a vault file already",
            Problem::NotAVault => "this is not a MyXterm vault file",
            Problem::Damaged => "the vault file is damaged",
            Problem::WrongPassword => "wrong master password",
            Problem::Newer => "the vault file was written by a newer MyXterm",
            Problem::KdfRefused => {
                "the vault file asks for more memory or time than MyXterm allows"
            }
            Problem::KdfHeavy { mib, passes } => {
                return write!(
                    f,
                    "unlocking this vault file takes {mib} MiB of memory and {passes} passes, more than MyXterm uses"
                );
            }
            Problem::TooLarge => "the vault file is too large",
            Problem::OtherVault => "the file is another vault",
            Problem::Rekeyed => "the master password was changed elsewhere; unlock the vault again",
            Problem::Older { .. } => {
                "the vault file is older than the one last used on this computer"
            }
            Problem::Password(PasswordProblem::TooShort) => {
                return write!(
                    f,
                    "the master password needs at least {MIN_PASSWORD_CHARS} characters"
                );
            }
            Problem::Password(PasswordProblem::TooLong) => "the master password is too long",
            Problem::Password(PasswordProblem::TooSimple) => {
                "the master password is too easy to guess"
            }
            Problem::NoMemory => "not enough memory to unlock the vault",
            Problem::Busy => "another MyXterm keeps writing the vault file; try again",
            Problem::Internal => "the vault file could not be written",
        };
        f.write_str(text)
    }
}

impl From<vf::Error> for Problem {
    fn from(e: vf::Error) -> Problem {
        match e {
            vf::Error::NotAVault => Problem::NotAVault,
            vf::Error::Damaged => Problem::Damaged,
            vf::Error::WrongPassword => Problem::WrongPassword,
            vf::Error::NewerFormat { .. } => Problem::Newer,
            vf::Error::ParamsOutOfRange => Problem::KdfRefused,
            vf::Error::TooLarge => Problem::TooLarge,
            vf::Error::OtherVault => Problem::OtherVault,
            vf::Error::StaleKey => Problem::Rekeyed,
            vf::Error::InvalidPassword => Problem::Password(PasswordProblem::TooLong),
            vf::Error::OutOfMemory => Problem::NoMemory,
            _ => Problem::Internal,
        }
    }
}

impl From<Problem> for Error {
    fn from(p: Problem) -> Error {
        Error::VaultFile(p)
    }
}

fn format_error(e: vf::Error) -> Error {
    Problem::from(e).into()
}

/// The vault file as anybody can see it, without the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// No vault file and no backup of one.
    None,
    /// The file is gone, the backup is there.
    OnlyBackup,
    Vault {
        id: VaultId,
        /// Unlocking takes more memory or time than MyXterm itself would write into a file: ask before.
        heavy: bool,
    },
    Bad(Problem),
}

/// The lock, for the status bar and the settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    Locked,
    Open,
    /// The password was right, but the file is older than the last one seen: waits for the person's answer.
    Older {
        seen: u64,
        file: u64,
    },
}

/// What [`VaultFile::unlock`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unlocked {
    pub id: VaultId,
    /// Secrets in the vault.
    pub secrets: usize,
    /// (last seen, in the file): the vault stays closed until [`VaultFile::accept_older`].
    pub older: Option<(u64, u64)>,
    /// The file's key derivation is weaker than MyXterm writes today: change the password to the same one
    /// ([`VaultFile::change_password`]) with [`new_kdf`].
    pub weak: bool,
}

/// How a new vault, or a changed password, derives its key on this machine: memory by the installed RAM, passes so that
/// one derivation takes half a second. Runs the derivation once or twice: never on the UI thread.
pub fn new_kdf(total_ram_bytes: u64) -> vf::KdfParams {
    let base = vf::KdfParams::for_total_memory(total_ram_bytes);
    let time = |p: &vf::KdfParams| {
        let start = std::time::Instant::now();
        vf::kdf_probe(p).ok().map(|()| start.elapsed())
    };
    match time(&base) {
        Some(took) => base.calibrated(took),
        // Not even one derivation fits: the small setting, which every machine that runs MyXterm can take.
        None => match time(&vf::KdfParams::LOW_MEMORY) {
            Some(took) => vf::KdfParams::LOW_MEMORY.calibrated(took),
            None => vf::KdfParams::LOW_MEMORY,
        },
    }
}

/// Whether `password` may protect a vault: long enough and not one of the first a guesser tries. The rest is the
/// person's choice; no claim of strength is made here.
pub fn check_new_password(password: &str) -> std::result::Result<(), PasswordProblem> {
    if password.len() > vf::MAX_PASSWORD_BYTES {
        return Err(PasswordProblem::TooLong);
    }
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(PasswordProblem::TooShort);
    }
    if too_simple(password) {
        return Err(PasswordProblem::TooSimple);
    }
    Ok(())
}

fn too_simple(password: &str) -> bool {
    /// Runs a guesser tries first, forwards and backwards, also when they repeat.
    const RUNS: [&str; 7] = [
        "01234567890123456789",
        "abcdefghijklmnopqrstuvwxyz",
        "qwertyuiopasdfghjklzxcvbnm",
        "qwertzuiopasdfghjklyxcvbnm",
        "azertyuiopqsdfghjklmwxcvbn",
        "1qaz2wsx3edc4rfv5tgb6yhn7ujm8ik,9ol.0p;/",
        "1q2w3e4r5t6y7u8i9o0p",
    ];
    /// Words that make a password long but not harder to guess.
    const WORDS: [&str; 12] = [
        "password",
        "passw0rd",
        "passwort",
        "myxterm",
        "mobaxterm",
        "administrator",
        "welcome",
        "letmein",
        "iloveyou",
        "changeme",
        "qwerty",
        "secret",
    ];
    let lower: Zeroizing<Vec<char>> =
        Zeroizing::new(password.chars().flat_map(char::to_lowercase).collect());
    let mut kinds: Zeroizing<Vec<char>> = Zeroizing::new(lower.to_vec());
    kinds.sort_unstable();
    kinds.dedup();
    if kinds.len() < 5 {
        return true;
    }
    // What is left after the known words, runs of three or more and doubled characters are taken out.
    let mut rest = 0usize;
    let mut at = 0usize;
    while at < lower.len() {
        let here = &lower[at..];
        let word = WORDS
            .iter()
            .filter(|w| starts_with(here, w.chars()))
            .map(|w| w.len())
            .max()
            .unwrap_or(0);
        let run = RUNS
            .iter()
            .flat_map(|r| {
                [
                    longest_run(here, r.chars()),
                    longest_run(here, r.chars().rev()),
                ]
            })
            .max()
            .unwrap_or(0);
        let same = here.iter().take_while(|c| **c == here[0]).count();
        let known = word
            .max(if run >= 3 { run } else { 0 })
            .max(if same >= 3 { same } else { 0 });
        rest += 1;
        at += known.max(1);
    }
    rest < 6
}

fn starts_with(text: &[char], mut word: impl Iterator<Item = char>) -> bool {
    let mut n = 0;
    loop {
        match word.next() {
            None => return true,
            Some(c) if text.get(n) == Some(&c) => n += 1,
            Some(_) => return false,
        }
    }
}

/// How many characters at the start of `text` stand in the same order somewhere in `run`.
fn longest_run(text: &[char], run: impl Iterator<Item = char>) -> usize {
    let run: Vec<char> = run.collect();
    (0..run.len())
        .map(|from| {
            run[from..]
                .iter()
                .zip(text)
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(0)
}

/// The vault file. See the module's text.
pub struct VaultFile {
    path: PathBuf,
    /// Last seen generation per vault id. Beside the app's local state, not beside the vault.
    seen: PathBuf,
    slot: Mutex<Slot>,
}

struct Slot {
    /// The vault the logins of this profile were saved in; `None` before the first one is created or chosen.
    expect: Option<VaultId>,
    /// Goes up with every [`VaultFile::lock`]: an unlock that was running then stays without effect.
    epoch: u64,
    open: Option<Arc<Mutex<Open>>>,
}

struct Open {
    vault: vf::Unlocked,
    /// The highest generation seen of this vault, here or in an earlier run.
    seen: u64,
    /// The generation of the file when it is older than that: nothing goes in or out until the person agrees.
    older: Option<u64>,
}

impl std::fmt::Debug for VaultFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VaultFile({})", self.path.display())
    }
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a write inside the writers' lock stopped.
enum Stop {
    /// Nothing to change: the file stays as it is.
    Nothing,
    /// Somebody else wrote since the file was read.
    Again,
    Io(std::io::Error),
    Failed(Error),
}

impl From<std::io::Error> for Stop {
    fn from(e: std::io::Error) -> Stop {
        Stop::Io(e)
    }
}

impl From<Error> for Stop {
    fn from(e: Error) -> Stop {
        Stop::Failed(e)
    }
}

impl Open {
    fn new(vault: vf::Unlocked, seen: u64, older: Option<u64>) -> Arc<Mutex<Open>> {
        Arc::new(Mutex::new(Open { vault, seen, older }))
    }

    /// Decrypts `bytes` and takes them as the present version, unless they are older than what was seen before.
    fn take(&mut self, bytes: &[u8]) -> Result<vf::Payload> {
        // Authenticated first: only then is the header's generation true.
        let payload = self.vault.read(bytes).map_err(format_error)?;
        let info = vf::peek(bytes).map_err(format_error)?;
        let (seen, file) = (self.seen, info.generation);
        if file < seen {
            self.older = Some(file);
            return Err(Problem::Older { seen, file }.into());
        }
        (self.seen, self.older) = (file, None);
        if info == self.vault.info() {
            return Ok(payload);
        }
        drop(payload);
        self.vault.reload(bytes).map_err(format_error)
    }
}

impl VaultFile {
    /// The vault at `path`; `seen` is where this computer remembers the last version it saw. `expect` is the vault the
    /// profile's logins are in: any other file at `path` is refused ([`Problem::OtherVault`]). Reads nothing.
    pub fn new(
        path: impl Into<PathBuf>,
        seen: impl Into<PathBuf>,
        expect: Option<VaultId>,
    ) -> VaultFile {
        VaultFile {
            path: path.into(),
            seen: seen.into(),
            slot: Mutex::new(Slot {
                expect,
                epoch: 0,
                open: None,
            }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What is on disk, without a password.
    pub fn look(&self) -> Result<Look> {
        Ok(match self.read(&self.path)? {
            None if self.backup_there() => Look::OnlyBackup,
            None => Look::None,
            Some(bytes) => match vf::peek(&bytes) {
                Ok(info) => Look::Vault {
                    id: info.vault_id,
                    heavy: heavy(&info.kdf).is_some(),
                },
                Err(e) => Look::Bad(e.into()),
            },
        })
    }

    pub fn state(&self) -> LockState {
        let Some(open) = guard(&self.slot).open.clone() else {
            return LockState::Locked;
        };
        // A running read or write holds it: then the vault is open, and nobody waits here for a disk.
        let older = open.try_lock().ok().and_then(|o| Some((o.seen, o.older?)));
        older.map_or(LockState::Open, |(seen, file)| LockState::Older {
            seen,
            file,
        })
    }

    /// Forgets the key. Returns at once, also while a read or write runs or somebody is just unlocking.
    pub fn lock(&self) {
        let mut slot = guard(&self.slot);
        slot.epoch += 1;
        slot.open = None;
    }

    /// Makes a new, empty vault and opens it. Never over a file that is there. Runs the key derivation.
    pub fn create(&self, password: &str, kdf: vf::KdfParams) -> Result<VaultId> {
        check_new_password(password).map_err(Problem::Password)?;
        match self.look()? {
            Look::None => {}
            Look::OnlyBackup => return Err(Problem::OnlyBackup.into()),
            Look::Vault { .. } | Look::Bad(_) => return Err(Problem::Exists.into()),
        }
        let epoch = guard(&self.slot).epoch;
        let (bytes, vault) = vf::create(password, kdf, &mut vf::OsRng).map_err(format_error)?;
        let id = vault.info().vault_id;
        store::save_checked(&self.path, Fingerprint::MISSING, false, |disk| match disk {
            OnDisk::Unchanged => Ok(bytes),
            OnDisk::Changed(_) => Err(Stop::Failed(Problem::Exists.into())),
        })
        .map_err(|e| self.stopped(e))?;
        let seen = vault.generation();
        self.remember(&id, seen, false);
        let mut slot = guard(&self.slot);
        slot.expect = Some(id);
        if slot.epoch == epoch {
            slot.open = Some(Open::new(vault, seen, None));
        }
        Ok(id)
    }

    /// Opens the vault with the master password. Runs the key derivation; a file that asks for more than MyXterm writes
    /// is refused with [`Problem::KdfHeavy`] unless `heavy_ok` (the person was asked). [`Problem::Locked`] when
    /// [`VaultFile::lock`] was called meanwhile.
    pub fn unlock(&self, password: &str, heavy_ok: bool) -> Result<Unlocked> {
        let (epoch, expect) = {
            let slot = guard(&self.slot);
            (slot.epoch, slot.expect)
        };
        let bytes = self.present()?;
        let info = vf::peek(&bytes).map_err(format_error)?;
        if expect.is_some_and(|id| id != info.vault_id) {
            return Err(Problem::OtherVault.into());
        }
        if !heavy_ok && let Some(p) = heavy(&info.kdf) {
            return Err(p.into());
        }
        let (vault, payload) = vf::open(&bytes, password).map_err(format_error)?;
        let secrets = table::entries(&payload)?.len();
        drop(payload);
        let id = info.vault_id;
        let file = vault.generation();
        let seen = self.last_seen(&id).max(file);
        let weak = vault.kdf_below_floor();
        if seen == file {
            self.remember(&id, file, false);
            self.freshen_backup(&bytes, &info);
        }
        let mut slot = guard(&self.slot);
        if slot.epoch != epoch {
            return Err(Problem::Locked.into());
        }
        slot.expect = Some(id);
        slot.open = Some(Open::new(vault, seen, (file < seen).then_some(file)));
        Ok(Unlocked {
            id,
            secrets,
            older: (file < seen).then_some((seen, file)),
            weak,
        })
    }

    /// The person agreed to go on with the older file that is there now (a restored backup).
    pub fn accept_older(&self) -> Result<()> {
        let open = self.current()?;
        let mut o = guard(&open);
        let bytes = self.present()?;
        o.vault.reload(&bytes).map_err(format_error)?;
        (o.seen, o.older) = (o.vault.generation(), None);
        self.remember(&o.vault.info().vault_id, o.seen, true);
        Ok(())
    }

    /// Changes the master password: a new data key, so an old copy of the file with the old password opens nothing written
    /// later. Asks for the old password again. Runs the key derivation twice, not under the writers' lock.
    pub fn change_password(&self, old: &str, new: &str, kdf: vf::KdfParams) -> Result<()> {
        // The same password again is how a weak key derivation is renewed; its length was the person's choice then.
        if new != old {
            check_new_password(new).map_err(Problem::Password)?;
        }
        let (epoch, expect) = {
            let slot = guard(&self.slot);
            (slot.epoch, slot.expect)
        };
        for _ in 0..TRIES {
            let bytes = self.present()?;
            let info = vf::peek(&bytes).map_err(format_error)?;
            if expect.is_some_and(|id| id != info.vault_id) {
                return Err(Problem::OtherVault.into());
            }
            let (mut vault, payload) = vf::open(&bytes, old).map_err(format_error)?;
            let (seen, file) = (self.last_seen(&info.vault_id), vault.generation());
            if file < seen {
                return Err(Problem::Older { seen, file }.into());
            }
            table::entries(&payload)?;
            let next = vault
                .rekey(new, kdf, &payload, &mut vf::OsRng)
                .map_err(format_error)?;
            drop(payload);
            let written = next.clone();
            match store::save_checked(&self.path, Fingerprint::of(Some(&bytes)), false, |disk| {
                match disk {
                    OnDisk::Unchanged => Ok(next),
                    OnDisk::Changed(_) => Err(Stop::Again),
                }
            }) {
                Ok(_) => {}
                Err(Stop::Again) => continue,
                Err(e) => return Err(self.stopped(e)),
            }
            let seen = vault.generation();
            self.remember(&info.vault_id, seen, false);
            let mut slot = guard(&self.slot);
            if slot.epoch == epoch {
                slot.open = Some(Open::new(vault, seen, None));
            }
            drop(slot);
            return self.renew_backup(&written);
        }
        Err(Problem::Busy.into())
    }

    /// Puts the backup in the place of a missing or damaged vault file and opens it. The file that was there is kept as
    /// `<name>.damaged`. Runs the key derivation.
    pub fn restore_backup(&self, password: &str) -> Result<Unlocked> {
        let backup = self.backup_path();
        let bytes = self
            .read(&backup)?
            .ok_or(Error::VaultFile(Problem::Missing))?;
        let info = vf::peek(&bytes).map_err(format_error)?;
        if guard(&self.slot)
            .expect
            .is_some_and(|id| id != info.vault_id)
        {
            return Err(Problem::OtherVault.into());
        }
        let (vault, payload) = vf::open(&bytes, password).map_err(format_error)?;
        table::entries(&payload)?;
        drop((vault, payload));
        let io = |p: &Path| {
            let p = p.to_path_buf();
            move |e| Error::Io(p, e)
        };
        if let Some(bad) = self.read(&self.path)? {
            let mut name = self.real_path().into_os_string();
            name.push(".damaged");
            let aside = PathBuf::from(name);
            store::write_atomic(&aside, &bad, false).map_err(io(&aside))?;
        }
        store::write_atomic(&self.path, &bytes, false).map_err(io(&self.path))?;
        // The person chose this version: it is the last seen one now.
        self.remember(&info.vault_id, info.generation, true);
        self.unlock(password, true)
    }

    /// The ids in the vault, in order.
    pub fn ids(&self) -> Result<Vec<String>> {
        self.with_table(|t| Ok(t.iter().map(|(id, _)| (*id).to_string()).collect()))
    }

    fn current(&self) -> Result<Arc<Mutex<Open>>> {
        guard(&self.slot)
            .open
            .clone()
            .ok_or_else(|| Problem::Locked.into())
    }

    fn is_current(&self, open: &Arc<Mutex<Open>>) -> bool {
        guard(&self.slot)
            .open
            .as_ref()
            .is_some_and(|o| Arc::ptr_eq(o, open))
    }

    fn with_table<T>(&self, f: impl FnOnce(&[(&str, &[u8])]) -> Result<T>) -> Result<T> {
        let open = self.current()?;
        let found = {
            let mut o = guard(&open);
            let before = o.seen;
            let bytes = self.present()?;
            let payload = o.take(&bytes)?;
            if o.seen > before {
                self.remember(&o.vault.info().vault_id, o.seen, false);
            }
            f(&table::entries(&payload)?)?
        };
        // Locked while the file was read: nothing leaves any more (a `Secret` is wiped as it is dropped).
        if self.is_current(&open) {
            Ok(found)
        } else {
            Err(Problem::Locked.into())
        }
    }

    /// Reads the file under the writers' lock, lets `change` make the new table of it, and writes that. `Ok(None)`: nothing
    /// to change, nothing written.
    fn write(
        &self,
        keep_previous: bool,
        change: impl FnOnce(&[(&str, &[u8])]) -> Result<Option<Zeroizing<Vec<u8>>>>,
    ) -> Result<Option<Vec<u8>>> {
        let open = self.current()?;
        let mut o = guard(&open);
        let mut written = None;
        // `MISSING` on purpose: whatever is there is handed over, and the change is made on top of it.
        let saved = store::save_checked(&self.path, Fingerprint::MISSING, keep_previous, |disk| {
            let bytes = match disk {
                OnDisk::Changed(Some(bytes)) => bytes,
                _ => return Err(Stop::Failed(self.gone())),
            };
            let payload = o.take(&bytes)?;
            let entries = table::entries(&payload)?;
            let Some(next) = change(&entries)? else {
                return Err(Stop::Nothing);
            };
            let next = o
                .vault
                .seal(&next, &mut vf::OsRng)
                .map_err(|e| Stop::Failed(format_error(e)))?;
            written = Some(next.clone());
            Ok(next)
        });
        match saved {
            Ok(_) => {
                o.seen = o.vault.generation();
                self.remember(&o.vault.info().vault_id, o.seen, false);
                Ok(written)
            }
            Err(Stop::Nothing) => Ok(None),
            Err(e) => Err(self.stopped(e)),
        }
    }

    fn stopped(&self, stop: Stop) -> Error {
        match stop {
            Stop::Io(e) => Error::Io(self.path.clone(), e),
            Stop::Failed(e) => e,
            Stop::Again => Problem::Busy.into(),
            Stop::Nothing => Problem::Internal.into(),
        }
    }

    fn read(&self, path: &Path) -> Result<Option<Vec<u8>>> {
        store::read(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::InvalidData {
                Problem::TooLarge.into()
            } else {
                Error::Io(path.to_path_buf(), e)
            }
        })
    }

    /// The file's bytes; missing is an error, never an empty vault.
    fn present(&self) -> Result<Vec<u8>> {
        self.read(&self.path)?.ok_or_else(|| self.gone())
    }

    fn gone(&self) -> Error {
        if self.backup_there() {
            Problem::OnlyBackup.into()
        } else {
            Problem::Missing.into()
        }
    }

    /// The file itself when `path` is a link: temp, lock and backup files are beside it.
    fn real_path(&self) -> PathBuf {
        match std::fs::symlink_metadata(&self.path) {
            Ok(m) if m.file_type().is_symlink() => {
                std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone())
            }
            _ => self.path.clone(),
        }
    }

    fn backup_path(&self) -> PathBuf {
        store::backup_path(&self.real_path())
    }

    fn backup_there(&self) -> bool {
        std::fs::symlink_metadata(self.backup_path()).is_ok()
    }

    /// Makes the backup the version just written, because the one before holds what the person took away. If that
    /// can't be done the old backup is removed; if that can't either, it is an error that names the file.
    fn renew_backup(&self, bytes: &[u8]) -> Result<()> {
        let backup = self.backup_path();
        let Err(e) = store::write_atomic(&backup, bytes, false) else {
            return Ok(());
        };
        match std::fs::remove_file(&backup) {
            Ok(()) => Ok(()),
            Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::Io(backup, e)),
        }
    }

    /// After a password change that was interrupted before [`VaultFile::renew_backup`]: the backup still opens with the
    /// old password. `now` was just opened with the present one, so it is a good copy to put there.
    fn freshen_backup(&self, now: &[u8], info: &vf::Info) {
        let Ok(Some(old)) = store::read(&self.backup_path()) else {
            return;
        };
        if vf::peek(&old).is_ok_and(|o| {
            o.vault_id == info.vault_id && o.key_id != info.key_id && o.generation < info.generation
        }) {
            let _ = self.renew_backup(now);
        }
    }

    fn last_seen(&self, id: &VaultId) -> u64 {
        // Unreadable counts as never seen: it is a warning against old copies, not a lock.
        let bytes = store::read(&self.seen).ok().flatten().unwrap_or_default();
        seen::parse(&bytes)
            .into_iter()
            .find(|(i, _)| i == id)
            .map_or(0, |(_, g)| g)
    }

    /// Notes the generation; lower than the noted one only with `force`. A failure is left: the vault itself is written,
    /// and only the warning about an old copy could be missed.
    fn remember(&self, id: &VaultId, generation: u64, force: bool) {
        let _ = store::save_checked(&self.seen, Fingerprint::MISSING, false, |disk| {
            let now = match disk {
                OnDisk::Changed(Some(b)) => b,
                _ => Vec::new(),
            };
            match seen::with(seen::parse(&now), id, generation, force) {
                Some(next) => Ok(next),
                None => Err(Stop::Nothing),
            }
        });
    }
}

impl SecretStore for VaultFile {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        let found = self.get_many(&[id])?;
        Ok(found.into_iter().next().flatten())
    }

    /// The file is read and decrypted once.
    fn get_many(&self, ids: &[&str]) -> Result<Vec<Option<Secret>>> {
        ids.iter().try_for_each(|id| check_id(id))?;
        self.with_table(|t| {
            let one = |id: &&str| {
                let at = t.binary_search_by(|(i, _)| (*i).cmp(id)).ok()?;
                Some(Secret::from_slice(t[at].1))
            };
            Ok(ids.iter().map(one).collect())
        })
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        self.set_many(&[(id, secret)])
    }

    /// One write: all of them or none.
    fn set_many(&self, items: &[(&str, &Secret)]) -> Result<()> {
        for (id, secret) in items {
            check_id(id)?;
            check_secret(secret)?;
        }
        let changes: Vec<_> = (items.iter())
            .map(|(id, secret)| (*id, Some(secret.expose())))
            .collect();
        self.write(true, |t| table::with(t, &changes))?;
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<bool> {
        self.delete_many(&[id])
    }

    /// One write, and one new backup.
    fn delete_many(&self, ids: &[&str]) -> Result<bool> {
        ids.iter().try_for_each(|id| check_id(id))?;
        let changes: Vec<_> = ids.iter().map(|id| (*id, None)).collect();
        match self.write(false, |t| table::with(t, &changes))? {
            Some(written) => self.renew_backup(&written).map(|()| true),
            None => Ok(false),
        }
    }
}

/// Above what [`new_kdf`] can ever give.
fn heavy(kdf: &vf::KdfParams) -> Option<Problem> {
    let most = vf::KdfParams::DEFAULT;
    (kdf.m_kib() > most.m_kib() || kdf.t() > vf::CALIBRATION_MAX_T || kdf.p() > most.p()).then(
        || Problem::KdfHeavy {
            mib: kdf.m_kib() / 1024,
            passes: kdf.t(),
        },
    )
}

/// The decrypted content: `version u16 | count u32 | count × (id_len u8 | id | secret_len u32 | secret)`, little endian, ids in
/// ascending order. An empty payload is an empty table (a vault just created).
mod table {
    use super::{Problem, Result};
    use crate::{MemoryStore, Secret, valid_id};
    use std::collections::BTreeMap;
    use zeroize::Zeroizing;

    const VERSION: u16 = 1;
    const HEAD: usize = 6;

    /// The entries, borrowed from the payload (no copy of a secret). It is authenticated already; a wrong shape means a
    /// fault of the writer and is refused as a whole.
    pub(super) fn entries(payload: &[u8]) -> Result<Vec<(&str, &[u8])>> {
        if payload.is_empty() {
            return Ok(Vec::new());
        }
        let version = payload
            .first_chunk::<2>()
            .map(|v| u16::from_le_bytes(*v))
            .ok_or(Problem::Damaged)?;
        if version > VERSION {
            return Err(Problem::Newer.into());
        }
        Ok(parse(payload).ok_or(Problem::Damaged)?)
    }

    fn parse(payload: &[u8]) -> Option<Vec<(&str, &[u8])>> {
        let (head, mut rest) = payload.split_at_checked(HEAD)?;
        if u16::from_le_bytes(*head.first_chunk::<2>()?) != VERSION {
            return None;
        }
        let count = usize::try_from(u32::from_le_bytes(*head.last_chunk::<4>()?)).ok()?;
        if count > MemoryStore::MAX_ITEMS {
            return None;
        }
        let mut out: Vec<(&str, &[u8])> = Vec::new();
        for _ in 0..count {
            let (len, r) = rest.split_first()?;
            let (id, r) = r.split_at_checked(usize::from(*len))?;
            let id = std::str::from_utf8(id).ok()?;
            let (len, r) = r.split_first_chunk::<4>()?;
            let len = usize::try_from(u32::from_le_bytes(*len)).ok()?;
            let (secret, r) = r.split_at_checked(len)?;
            if !valid_id(id)
                || secret.is_empty()
                || len > Secret::MAX_LEN
                || out.last().is_some_and(|(before, _)| *before >= id)
            {
                return None;
            }
            out.push((id, secret));
            rest = r;
        }
        rest.is_empty().then_some(out)
    }

    /// `entries` with each `id` of `changes` set to its secret, or without it. `None`: that changes nothing. Written into one
    /// buffer of the right size, so growing never leaves a copy behind.
    pub(super) fn with(
        entries: &[(&str, &[u8])],
        changes: &[(&str, Option<&[u8]>)],
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let mut all: BTreeMap<&str, &[u8]> = entries.iter().copied().collect();
        let mut changed = false;
        for (id, secret) in changes {
            changed |= match secret {
                Some(s) => all.insert(id, s) != Some(*s),
                None => all.remove(id).is_some(),
            };
        }
        if !changed {
            return Ok(None);
        }
        if all.len() > MemoryStore::MAX_ITEMS {
            return Err(Problem::TooLarge.into());
        }
        let size = HEAD + all.iter().map(|(i, s)| 5 + i.len() + s.len()).sum::<usize>();
        let mut out = Zeroizing::new(Vec::with_capacity(size));
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(all.len() as u32).to_le_bytes());
        for (i, s) in all {
            // Ids are at most 64 bytes and secrets at most `Secret::MAX_LEN`, checked before they come here.
            out.push(i.len() as u8);
            out.extend_from_slice(i.as_bytes());
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s);
        }
        debug_assert_eq!(out.len(), size);
        Ok(Some(out))
    }
}

/// The last seen generations: one line `<vault id in hex> <generation>` each, the one used last first.
mod seen {
    use super::VaultId;

    /// More vaults than anybody uses; the oldest lines go.
    const MAX: usize = 32;

    pub(super) fn parse(bytes: &[u8]) -> Vec<(VaultId, u64)> {
        String::from_utf8_lossy(bytes)
            .lines()
            .filter_map(|line| {
                let (id, generation) = line.split_once(' ')?;
                let id = data_encoding::HEXLOWER.decode(id.as_bytes()).ok()?;
                Some((id.try_into().ok()?, generation.trim().parse().ok()?))
            })
            .take(MAX)
            .collect()
    }

    /// The new file, or `None` when the noted generation is at least as high and `force` isn't set.
    pub(super) fn with(
        mut all: Vec<(VaultId, u64)>,
        id: &VaultId,
        generation: u64,
        force: bool,
    ) -> Option<Vec<u8>> {
        let before = all.iter().find(|(i, _)| i == id).map(|(_, g)| *g);
        if before == Some(generation) || (!force && before.is_some_and(|b| b > generation)) {
            return None;
        }
        all.retain(|(i, _)| i != id);
        all.insert(0, (*id, generation));
        all.truncate(MAX);
        let mut out = String::new();
        for (id, generation) in all {
            out.push_str(&format!(
                "{} {generation}\n",
                data_encoding::HEXLOWER.encode(&id)
            ));
        }
        Some(out.into_bytes())
    }
}

#[cfg(test)]
#[path = "file_store_tests.rs"]
mod tests;
