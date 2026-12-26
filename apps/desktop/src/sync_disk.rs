//! What sync (SYNC-001) needs from this computer: the settings files, the keychain, the backups and a lock. No window; every
//! call may block, so it is used off the interface's thread.

use myxterm_l10n::tr;
use myxterm_sessions::Store;
use myxterm_sessions::env_labels::EnvLabels;
use myxterm_sync::engine::Home;
use myxterm_sync::item::Local;
use myxterm_sync::plan::Changes;
use myxterm_sync::seal::Secrets;
use myxterm_sync::state::State;
use myxterm_vault::{Secret, SecretStore};
use std::fs::File;
use std::path::PathBuf;
use std::time::SystemTime;

const STATE: &str = "sync-state.json";
const LOCK: &str = "sync.lock";
const WATCHED: [&str; 4] = ["sessions.toml", "environments.toml", "snippets.toml", STATE];

/// Size and time of each file sync reads here: equal stamps mean that nobody has saved.
pub(crate) type Stamp = [Option<(u64, SystemTime)>; 4];

pub(crate) struct Disk {
    dir: PathBuf,
}

/// The policy that turns sync off, and the id of its settings row.
pub(crate) const POLICY: &str = "sync_enabled";

impl Disk {
    /// `Err`: why there is no sync here, in words.
    pub fn here() -> Result<Disk, String> {
        if std::env::var_os("MYXTERM_DEMO").is_some() {
            return Err(tr!("Demo mode doesn't sync.").into());
        }
        if myxterm_paths::is_portable() {
            return Err(tr!("Sync isn't available in portable mode yet: its key belongs in the keychain of a computer.").into());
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

    pub fn connected(&self) -> bool {
        self.dir.join(STATE).exists()
    }

    pub fn forget_state(&self) -> std::io::Result<()> {
        std::fs::remove_file(self.dir.join(STATE))
    }

    pub fn stamp(&self) -> Stamp {
        WATCHED.map(|f| {
            let m = std::fs::metadata(self.dir.join(f)).ok()?;
            Some((m.len(), m.modified().ok()?))
        })
    }

    /// Two MyXterms on one profile take turns. `None`: the other one syncs now. Given back when the file is dropped, also by
    /// a crash.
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

    /// Folders whose content must not end up in a shared one.
    pub fn private(&self) -> Vec<PathBuf> {
        let ssh = myxterm_paths::home_dir().map(|h| h.join(".ssh"));
        ssh.into_iter().chain([self.dir.clone()]).collect()
    }
}

/// Tests never touch the keychain of the person who runs them.
#[cfg(test)]
pub(crate) fn secrets() -> Box<dyn SecretStore> {
    use std::sync::{Arc, OnceLock};
    static MEM: OnceLock<Arc<myxterm_vault::MemoryStore>> = OnceLock::new();
    Box::new(MEM.get_or_init(Arc::default).clone())
}

#[cfg(not(test))]
pub(crate) fn secrets() -> Box<dyn SecretStore> {
    myxterm_vault::platform_store()
}

impl Home for Disk {
    fn state(&self) -> Result<Option<State>, String> {
        let bytes = myxterm_paths::store::read(&self.dir.join(STATE)).map_err(|e| e.to_string())?;
        Ok(bytes.as_deref().and_then(State::parse))
    }

    fn save(&self, state: &State) -> Result<(), String> {
        myxterm_paths::store::write_atomic(&self.dir.join(STATE), &state.to_bytes(), false)
            .map_err(|e| e.to_string())
    }

    fn local(&self) -> Result<Local, String> {
        let s = Store::load(self.dir.join(WATCHED[0])).map_err(|e| e.to_string())?;
        if s.read_only() {
            return Err(tr!("The saved sessions are from a newer MyXterm.").into());
        }
        let labels = EnvLabels::load(&self.dir.join(WATCHED[1])).map_err(|e| e.to_string())?;
        let snippets =
            myxterm_snippets::Store::load(self.dir.join(WATCHED[2])).map_err(|e| e.to_string())?;
        Ok(Local {
            sessions: s.entries().to_vec(),
            folders: s.explicit_folders().to_vec(),
            looks: s.folder_looks().to_vec(),
            labels,
            snippets: snippets.all().to_vec(),
        })
    }

    /// The stores belong to the workspace: it writes them between the two halves of a pass.
    fn apply(&self, _: &Changes) -> Result<(), String> {
        Err("the workspace writes the stores".into()) // l10n: not-ui
    }

    fn backup(&self) -> Result<(), String> {
        myxterm_backup::History::new(&self.dir, crate::about::version())
            .snapshot(myxterm_backup::Reason::BeforeSync, self.now())
            .map(drop)
            .map_err(|e| e.to_string())
    }

    fn now(&self) -> u64 {
        crate::file_list::now_secs()
    }

    fn any_host(&self, credential: &str) -> bool {
        // A name nobody can have: only a credential for every host allows it.
        const NOBODY: &str = "any-host-check.invalid";
        myxterm_vault::CredentialStore::load(self.dir.join("credentials.toml"), secrets())
            .and_then(|s| s.details(credential))
            .map_or(true, |c| c.allows_host(NOBODY))
    }

    fn tunnels(&self) -> Result<std::collections::BTreeMap<String, usize>, String> {
        tunnels_through(&self.dir)
    }

    fn secret(&self, id: &str) -> Result<Option<Secrets>, String> {
        let s = secrets().get(id).map_err(|e| e.to_string())?;
        Ok(s.and_then(|s| Secrets::parse(s.expose())))
    }

    fn keep_secret(&self, id: &str, s: &Secrets) -> Result<(), String> {
        secrets()
            .set(id, &Secret::from_slice(&s.to_bytes()))
            .map_err(|e| e.to_string())
    }

    fn forget_secret(&self, id: &str) -> Result<(), String> {
        secrets().delete(id).map(drop).map_err(|e| e.to_string())
    }
}

/// How many tunnels of the Tunnels page go through each session.
pub(crate) fn tunnels_through(
    dir: &std::path::Path,
) -> Result<std::collections::BTreeMap<String, usize>, String> {
    let mut out = std::collections::BTreeMap::new();
    // One that can't be read stops the pass: a session with tunnels would go away unasked.
    let store =
        myxterm_tunnels::TunnelStore::load(dir.join("tunnels.toml")).map_err(|e| e.to_string())?;
    for t in store.tunnels() {
        if let myxterm_tunnels::Via::Session(id) = &t.via {
            *out.entry(id.clone()).or_default() += 1;
        }
    }
    Ok(out)
}
