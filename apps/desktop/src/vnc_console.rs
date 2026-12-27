//! The screen of a virtual machine in a VNC tab (VIRT-001): the bytes go through the virtualization server's own TLS
//! connection ([`myxterm_virt::Console`]) instead of a socket or `ssh`. The VNC engine gets them through the same relay
//! as for an SSH tunnel (ADR-0014 point 13), so it never gets an address, a ticket or the token.
//!
//! Each attempt asks for a console of its own: its ticket and password are good once.

use myxterm_remote_display::relay::{OutEnd, Relay};
use myxterm_virt::{Console, Stop};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// How long the engine's goodbye (key releases) may take when the tab ends.
const GOODBYE: Duration = Duration::from_secs(2);

/// Asks the server for a console. Blocks; called on a thread of its own, once per attempt.
pub(crate) type Open = Arc<dyn Fn() -> Result<Console, String> + Send + Sync>;

/// Which screen a tab shows, and how it is opened.
#[derive(Clone)]
pub(crate) struct Screen {
    /// The machine and its node, as the strip and the cards name it.
    pub what: String,
    /// The server's name.
    pub server: String,
    pub open: Open,
}

/// How the console ended, when the tab hadn't decided first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// There is no console. Why, for the user.
    NotOpened(String),
    /// It was open and closed before the machine's screen said anything.
    Silent,
    /// It ended after bytes: the engine reports it itself.
    Closed,
}

#[derive(Default)]
struct State {
    password: Option<Zeroizing<String>>,
    stop: Option<Stop>,
    end: Option<End>,
    /// The way to the machine is closed: everything the engine sent is written.
    written: bool,
}

struct Shared {
    relay: Relay,
    /// The tab decided the end: the console's own is no news.
    ending: AtomicBool,
    state: Mutex<State>,
    turned: Condvar,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn report(&self, end: End) {
        if !self.ending.swap(true, Ordering::AcqRel) {
            self.state().end = Some(end);
            (self.notify)();
        }
    }

    fn stop(&self) {
        self.ending.store(true, Ordering::Release);
        self.relay.stop();
        if let Some(s) = &self.state().stop {
            s.stop();
        }
    }
}

/// A running console of one attempt. Dropping it ends it.
pub(crate) struct ConsoleLink(Arc<Shared>);

impl ConsoleLink {
    pub fn start(
        open: Open,
        relay: Relay,
        notify: Box<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<ConsoleLink> {
        let s = Arc::new(Shared {
            relay,
            ending: AtomicBool::new(false),
            state: Mutex::default(),
            turned: Condvar::new(),
            notify,
        });
        let run = s.clone();
        std::thread::Builder::new()
            .name("vnc-console".into())
            .spawn(move || carry(&run, &open))?;
        Ok(ConsoleLink(s))
    }

    pub fn end(&self) -> Option<End> {
        self.0.state().end.clone()
    }

    /// The password of this console, once: the machine's VNC server asks for it.
    pub fn password(&self) -> Option<Zeroizing<String>> {
        self.0.state().password.take()
    }

    pub fn first_byte(&self) -> bool {
        self.0.relay.first_byte()
    }

    /// The engine's own report stands from now on.
    pub fn mark_ending(&self) {
        self.0.ending.store(true, Ordering::Release);
    }

    /// The clean end, on a thread of its own: what the engine still sends (key releases) goes out first.
    pub fn close(self) {
        self.mark_ending();
        let s = self.0.clone();
        let _ = std::thread::Builder::new()
            .name("vnc-console-end".into())
            .spawn(move || {
                // Until the thread is done the link must not stop it.
                let link = self;
                s.relay.wait_helper_gone(GOODBYE);
                s.relay.close_in();
                let until = Instant::now() + GOODBYE;
                let mut state = s.state();
                while state.stop.is_some() && !state.written {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    state = (s.turned.wait_timeout(state, left))
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                }
                drop(state);
                drop(link);
            });
    }
}

impl Drop for ConsoleLink {
    fn drop(&mut self) {
        self.0.stop();
    }
}

fn carry(s: &Arc<Shared>, open: &Open) {
    let Console {
        password,
        from,
        to,
        stop,
    } = match open() {
        Ok(c) => c,
        Err(why) => return s.report(End::NotOpened(why)),
    };
    {
        let mut state = s.state();
        if s.ending.load(Ordering::Acquire) {
            // Cancelled meanwhile: `from` and `to` end it.
            return;
        }
        (state.password, state.stop) = (Some(password), Some(stop));
    }
    let writer = s.clone();
    let writing = std::thread::Builder::new()
        .name("vnc-console-in".into())
        .spawn(move || {
            let mut to = to;
            let _ = writer.relay.pump_in(&mut to);
            // The connection closes only after what is still on its way.
            drop(to);
            writer.state().written = true;
            writer.turned.notify_all();
        });
    if let Err(e) = writing {
        return s.report(End::NotOpened(e.to_string()));
    }
    let end = s.relay.pump_out(from);
    if end == OutEnd::Stopped || s.ending.load(Ordering::Acquire) || s.relay.helper_gone() {
        return;
    }
    if s.relay.first_byte() {
        let _ = s.relay.end();
        s.report(End::Closed);
    } else {
        s.relay.stop();
        s.report(End::Silent);
    }
}
