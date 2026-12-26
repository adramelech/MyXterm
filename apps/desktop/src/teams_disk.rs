//! What team folders (TEAM-001) need from this computer: `teams.json`, a lock, the keychain for an editor's key, and the
//! team's folder. No window. What reads or writes a team's folder may take long, so it is called off the interface's thread.

use myxterm_l10n::tr;
use myxterm_team::folder::{BadFolder, Folder};
use myxterm_team::keys::Private;
use myxterm_team::state::State;
use myxterm_vault::Secret;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const STATE: &str = "teams.json";
const LOCK: &str = "teams.lock";
/// Far more than a full team needs.
const MAX_STATE: u64 = 256 << 20;

/// The policy that turns team folders off, and the id of their settings row.
pub(crate) const POLICY: &str = "teams_enabled";

/// Size and time of `teams.json`: unchanged means that no other MyXterm has written it.
pub(crate) type Stamp = Option<(u64, SystemTime)>;

pub(crate) struct Disk {
    dir: PathBuf,
}

impl Disk {
    /// `Err`: why there are no team folders here, in words.
    pub fn here() -> Result<Disk, String> {
        if std::env::var_os("MYXTERM_DEMO").is_some() {
            return Err(tr!("Demo mode has no team folders.").into());
        }
        if myxterm_paths::is_portable() {
            return Err(tr!("Team folders aren't available in portable mode yet: an editor's key belongs in the keychain of a computer.").into());
        }
        myxterm_sessions::data_writable()?;
        let dir = myxterm_sessions::data_dir()
            .ok_or_else(|| tr!("MyXterm has no data folder.").to_owned())?;
        // A window test without a throw-away profile must not touch the person's own.
        #[cfg(test)]
        if !std::env::var_os("MYXTERM_TEST_PROFILE").is_some_and(|own| dir.starts_with(own)) {
            return Err("not the throw-away profile".into()); // l10n: not-ui
        }
        Ok(Disk { dir })
    }

    pub fn stamp(&self) -> Stamp {
        let m = std::fs::metadata(self.dir.join(STATE)).ok()?;
        Some((m.len(), m.modified().ok()?))
    }

    /// `Ok(None)`: there is none. One that can't be used is an error: taken for none, the next write would forget every team,
    /// what was checked and every name (review R2 S5). The marks in the sessions hold either way.
    pub fn state(&self) -> Result<Option<State>, String> {
        let path = self.dir.join(STATE);
        let unusable = || {
            tr!(
                "What MyXterm knows of your teams can't be read, so nothing is changed: {file}. Put a backup of this file back, or move it away and join the teams again. Your sessions stay.",
                file = path.display().to_string()
            )
        };
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_STATE) {
            return Err(unusable());
        }
        let bytes = myxterm_paths::store::read(&path).map_err(|e| e.to_string())?;
        (bytes.as_deref())
            .map(|b| State::parse(b).ok_or_else(unusable))
            .transpose()
    }

    pub fn save(&self, state: &State) -> Result<(), String> {
        self.save_bytes(&state.to_bytes())
    }

    /// `bytes`: of [`State::to_bytes`], made where they had time.
    pub fn save_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        // What couldn't be read again isn't written.
        if bytes.is_empty() || bytes.len() as u64 > MAX_STATE {
            return Err(
                tr!("Your teams hold more than MyXterm can keep. Leave one of them.").into(),
            );
        }
        myxterm_paths::store::write_atomic(&self.dir.join(STATE), bytes, false)
            .map_err(|e| e.to_string())
    }

    /// Two MyXterms on one profile take turns. `None`: the other one writes now.
    pub fn lock(&self) -> Result<Option<File>, String> {
        let f = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(LOCK))
            .map_err(|e| e.to_string())?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
        }
    }

    pub fn tunnels(&self) -> Result<BTreeMap<String, usize>, String> {
        crate::sync_disk::tunnels_through(&self.dir)
    }

    /// Folders that must not become a team's: ours and the keys'.
    pub fn private(&self) -> Vec<PathBuf> {
        let ssh = myxterm_paths::home_dir().map(|h| h.join(".ssh"));
        ssh.into_iter().chain([self.dir.clone()]).collect()
    }
}

/// A team's folder, for one look or one job. `folder`: as it was found when it was chosen.
pub(crate) fn open(folder: &str) -> Result<Folder, BadFolder> {
    let own = Disk::here().map_err(BadFolder::System)?.private();
    Folder::again(Path::new(folder), &own)
}

/// A new key of this computer for one team, and where its private half is in the keychain.
pub(crate) fn new_key() -> Result<(Private, String), String> {
    let key = Private::new()?;
    let id = format!(
        "team-{}",
        key.key().to_string().get(..16).unwrap_or_default()
    );
    (crate::sync_disk::secrets())
        .set(&id, &Secret::from_slice(&key.to_bytes()[..]))
        .map_err(|e| e.to_string())?;
    Ok((key, id))
}

pub(crate) fn key(id: &str) -> Result<Private, String> {
    let gone = || tr!("Your key for this team isn't in the keychain of this computer.").to_owned();
    let s = (crate::sync_disk::secrets().get(id)).map_err(|e| e.to_string())?;
    s.and_then(|s| Private::from_bytes(s.expose()))
        .ok_or_else(gone)
}

/// A key that is left behind signs nothing: the owner takes it off the list.
pub(crate) fn forget_key(id: &str) {
    if let Err(e) = crate::sync_disk::secrets().delete(id) {
        eprintln!("myxterm: teams: the key stays in the keychain: {e}"); // l10n: not-ui stderr log
    }
}
