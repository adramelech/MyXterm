//! Places for clients. A stranger never makes the others wait: when the places for unproven clients are full, the oldest
//! one goes.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

/// Clients that have not shown a cookie yet.
pub const PENDING: usize = 32;
/// Clients of one server.
pub const LIVE: usize = 32;

/// One per server.
pub struct Gate {
    pending: Arc<Mutex<VecDeque<Arc<Notify>>>>,
    live: Arc<Semaphore>,
}

impl Default for Gate {
    fn default() -> Gate {
        Gate {
            pending: Arc::default(),
            live: Arc::new(Semaphore::new(LIVE)),
        }
    }
}

/// A place among the unproven clients, given back on drop.
pub(crate) struct Waiting {
    pending: Arc<Mutex<VecDeque<Arc<Notify>>>>,
    out: Arc<Notify>,
}

impl Waiting {
    /// Ends when a newer client got this place.
    pub(crate) async fn put_out(&self) {
        self.out.notified().await;
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut p = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        p.retain(|n| !Arc::ptr_eq(n, &self.out));
    }
}

impl Gate {
    pub(crate) fn arrive(&self) -> Waiting {
        let out = Arc::new(Notify::new());
        let mut p = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if p.len() >= PENDING
            && let Some(oldest) = p.pop_front()
        {
            oldest.notify_one();
        }
        p.push_back(out.clone());
        Waiting {
            pending: self.pending.clone(),
            out,
        }
    }

    pub(crate) fn enter(&self) -> Option<OwnedSemaphorePermit> {
        self.live.clone().try_acquire_owned().ok()
    }

    /// Unproven clients and clients let in, now.
    pub fn count(&self) -> (usize, usize) {
        let p = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        (p.len(), LIVE - self.live.available_permits())
    }
}
