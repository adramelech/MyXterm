//! What the helper needs of the system it runs on. Tests have their own.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::SystemTime;

use myxterm_screen::input::Held;
use myxterm_screen::{Hand, Monitor, Source};
use myxterm_screen_share::pipe::Ours;

pub trait System: Send + Sync {
    fn monitors(&self) -> Vec<Monitor>;
    /// Called on the thread that will look.
    fn source(&self, monitor: &Monitor) -> Box<dyn Source>;
    /// Called only when the app gives control, on the thread that will use it. `wake`: the person at the computer did
    /// something, ask the hand. `None`: nobody could look out for the person, so nobody gets control.
    fn hand(&self, monitor: &Monitor, wake: Wake) -> Option<Box<dyn Hand>>;
    /// MyXterm's own processes and windows, which no event may reach.
    fn ours(&self, ours: Ours);
    /// The name of the program on this computer that has this end of a connection, which was there `then`.
    fn program(&self, at: SocketAddr, then: SystemTime) -> Option<String>;
    /// Whether the system tells when it is locked.
    fn knows_lock(&self) -> bool {
        true
    }
    /// Lets go of what another helper held down.
    fn release(&self, held: &Held);
}

pub type Sys = Arc<dyn System>;
/// Called on any thread; never waits.
pub type Wake = Box<dyn Fn() + Send + Sync>;
