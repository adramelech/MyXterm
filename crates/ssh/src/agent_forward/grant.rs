//! Which shells of a connection keep the forwarded agent alive. A channel the server opens names no shell, so there is one
//! grant for the connection; it ends with the last shell that asked for it, and its channels with it.

use super::serve::{AgentForwarding, Forwarded, Stream};
use crate::x11::InboundGate;
use russh::keys::agent::AgentSessionBinding;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use tokio::runtime::Handle as Runtime;
use tokio::task::JoinSet;

#[derive(Default)]
pub(crate) struct AgentGate {
    grant: Mutex<Option<Grant>>,
    next: AtomicU64,
    /// Channels that were refused because nothing is forwarded, and whether that was said.
    refused: AtomicU64,
    said: AtomicBool,
}

struct Grant {
    forwarded: Arc<Forwarded>,
    shells: Vec<u64>,
    tasks: JoinSet<()>,
}

impl AgentGate {
    fn lock(&self) -> MutexGuard<'_, Option<Grant>> {
        self.grant.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Before the request goes out: a fast server opens a channel right after its answer. A second shell joins the grant
    /// that is there, with that one's settings.
    pub(crate) fn install(
        &self,
        fwd: &AgentForwarding,
        binding: Option<&AgentSessionBinding>,
    ) -> (u64, Arc<Forwarded>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut slot = self.lock();
        let g = slot.get_or_insert_with(|| Grant {
            forwarded: Arc::new(Forwarded::new(fwd.clone(), binding)),
            shells: Vec::new(),
            tasks: JoinSet::new(),
        });
        g.shells.push(id);
        (id, g.forwarded.clone())
    }

    /// One shell is gone (more than once does no harm); the last one takes every channel with it.
    fn release(&self, id: u64) {
        let mut slot = self.lock();
        let last = slot.as_mut().is_some_and(|g| {
            g.shells.retain(|s| *s != id);
            g.shells.is_empty()
        });
        if last {
            // Dropping the set ends its tasks, and with them the channels.
            slot.take();
        }
    }

    pub(crate) fn shutdown(&self) {
        self.lock().take();
    }

    /// The connection's own task asks; no waiting. `Err(true)`: say once that a channel was refused.
    pub(crate) fn admits(&self) -> Result<(), bool> {
        let slot = self.lock();
        match &*slot {
            Some(g) if g.forwarded.admits() => Ok(()),
            Some(_) => Err(false),
            None => {
                self.refused.fetch_add(1, Ordering::Relaxed);
                Err(!self.said.swap(true, Ordering::Relaxed))
            }
        }
    }

    pub(crate) fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    /// Serves a channel that was accepted. The last shell may have ended since: then dropping it closes it (see
    /// `X11Grant::spawn` for why that is safe).
    pub(crate) fn spawn(&self, chan: impl Stream + 'static, rt: &Runtime) {
        if let Some(g) = &mut *self.lock() {
            while g.tasks.try_join_next().is_some() {}
            let f = g.forwarded.clone();
            g.tasks.spawn_on(async move { f.serve(chan).await }, rt);
        }
    }
}

/// Keeps the grant for one shell.
pub(crate) struct AgentGuard {
    gate: Weak<InboundGate>,
    id: u64,
}

impl AgentGuard {
    pub(crate) fn new(gate: &Arc<InboundGate>, id: u64) -> AgentGuard {
        AgentGuard {
            gate: Arc::downgrade(gate),
            id,
        }
    }

    /// For the end of the shell's channel, which may come before its reader is dropped.
    pub(crate) fn end_hook(&self) -> crate::channel::OnEnd {
        let (gate, id) = (self.gate.clone(), self.id);
        Box::new(move || {
            if let Some(g) = gate.upgrade() {
                g.agent.release(id);
            }
        })
    }
}

impl Drop for AgentGuard {
    fn drop(&mut self) {
        if let Some(g) = self.gate.upgrade() {
            g.agent.release(self.id);
        }
    }
}
