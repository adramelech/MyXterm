//! What the helper needs of the system it runs on. Tests have their own.

use std::sync::Arc;

use myxterm_screen::input::Held;
use myxterm_screen::{Hand, Monitor, Source};
use myxterm_screen_share::pipe::Ours;

pub trait System: Send + Sync {
    fn monitors(&self) -> Vec<Monitor>;
    /// Called on the thread that will look.
    fn source(&self, monitor: &Monitor) -> Box<dyn Source>;
    /// Called only when the app gives control, on the thread that will use it.
    fn hand(&self, monitor: &Monitor) -> Box<dyn Hand>;
    /// MyXterm's own processes and windows, which no event may reach.
    fn ours(&self, ours: Ours);
    /// Lets go of what another helper held down.
    fn release(&self, held: &Held);
}

pub type Sys = Arc<dyn System>;
