//! The owner lock (design 4.2): only the app instance holding `agents.lock` in the data folder serves agents
//! ([`myxterm_local_endpoint::Lock`]).

use std::io;
use std::path::Path;

pub const LOCK_FILE: &str = "agents.lock";

/// Held for as long as this value lives.
#[derive(Debug)]
pub struct OwnerLock {
    _lock: myxterm_local_endpoint::Lock,
}

impl OwnerLock {
    /// `Ok(None)`: another instance serves agents.
    pub fn try_acquire(data_dir: &Path) -> io::Result<Option<OwnerLock>> {
        let lock = myxterm_local_endpoint::Lock::try_acquire(data_dir, LOCK_FILE)?;
        Ok(lock.map(|_lock| OwnerLock { _lock }))
    }
}
