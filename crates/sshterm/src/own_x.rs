//! MyXterm's own X server for one built-in SSH connection (SSH-018): between the engine's X11 grant and
//! `myxterm-x-server`. One server per connection, started at the first remote program that shows the grant's cookie,
//! ended with the grant.

use crate::broker::{NoteAction, NoteLevel, UiBroker};
use crate::files::EngineLink;
use myxterm_ssh::x11::{Duplex, OwnXServer};
use myxterm_ssh::{HopLabel, X11Forwarding, X11Mode};
use myxterm_x_server::{Answer, Ask, Launcher, Mark, Mode, Own, Pane};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use tokio::sync::watch;
use zeroize::Zeroizing;

/// The user chose MyXterm's own X server for this connection.
#[derive(Clone)]
pub struct OwnX {
    /// The session or its tab is PROD: asks in the tab before the start, and every window title says so.
    pub prod: bool,
    /// Starts the caged server program. The platform's part, from the desktop crate.
    pub launcher: Arc<dyn Launcher>,
}

impl fmt::Debug for OwnX {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OwnX(prod: {})", self.prod)
    }
}

impl PartialEq for OwnX {
    fn eq(&self, o: &OwnX) -> bool {
        self.prod == o.prod && Arc::ptr_eq(&self.launcher, &o.launcher)
    }
}

impl Eq for OwnX {}

/// The line of a tab that was marked PROD while it was open.
pub(crate) const NOW_PROD: &str = "This tab is PROD now, so MyXterm's X server is off for this connection and remote windows can't open. Reconnect the tab to be asked about it.";

/// What the button of [`NoteAction::StartXServer`] says once the server runs.
const RUNS: &str = "MyXterm's X server runs now. Start the remote program again.";

/// The pane's hand on the X server of its connection. It keeps nothing alive: after the connection it does nothing.
#[derive(Clone)]
pub struct XServerSeat {
    own: Weak<Own>,
    broker: Weak<UiBroker>,
    running: watch::Receiver<bool>,
}

impl fmt::Debug for XServerSeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "XServerSeat(running: {})", self.is_running())
    }
}

impl XServerSeat {
    pub fn new(own: &Arc<Own>, broker: &Arc<UiBroker>) -> XServerSeat {
        XServerSeat {
            own: Arc::downgrade(own),
            broker: Arc::downgrade(broker),
            running: own.running(),
        }
    }

    /// The person typed or pasted into this connection's terminal; call it before the bytes are sent. Never for input that
    /// comes from anywhere else: see [`Own::person_typed`].
    pub fn person_typed(&self) {
        if let Some(own) = self.own.upgrade() {
            own.person_typed();
        }
    }

    /// The button of [`NoteAction::StartXServer`]: brings up the card. Never waits.
    pub fn start(&self) {
        let (Some(own), broker) = (self.own.upgrade(), self.broker.clone()) else {
            return;
        };
        let Ok(rt) = crate::runtime() else { return };
        rt.spawn(async move {
            if own.start_by_hand().await
                && let Some(b) = broker.upgrade()
            {
                b.note(NoteLevel::Info, RUNS);
            }
        });
    }

    pub fn is_running(&self) -> bool {
        *self.running.borrow()
    }

    /// The remote programs that are connected now.
    pub fn programs(&self) -> usize {
        self.own.upgrade().map_or(0, |o| o.programs())
    }

    /// Resolves when the server started or ended since the last call; `false`: it never will again.
    pub async fn changed(&mut self) -> bool {
        self.running.changed().await.is_ok()
    }
}

struct Served(Arc<Own>);

impl OwnXServer for Served {
    fn serve(
        &self,
        channel: Box<dyn Duplex>,
        cookie: Zeroizing<[u8; 16]>,
        checked: Box<dyn Fn() + Send + Sync>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let own = self.0.clone();
        Box::pin(async move {
            own.serve(channel, &cookie, checked).await;
        })
    }

    fn end(&self) {
        self.0.end();
    }
}

/// What the engine forwards to. Limited is the engine's untrusted mode (its time limit included), Full the trusted one.
/// `Err`: why there is no X server, for the tab; another one is never used instead. The pane gets its [`XServerSeat`].
pub(crate) fn forwarding(
    x: &OwnX,
    mode: X11Mode,
    hop: HopLabel,
    broker: &Arc<UiBroker>,
    link: &EngineLink,
) -> Result<X11Forwarding, String> {
    x.launcher.ready()?;
    let served = match mode {
        X11Mode::Untrusted => Mode::Limited,
        X11Mode::Trusted => Mode::Full,
    };
    let mark = Mark::new(&hop.host, x.prod);
    let (asks, says, offers) = (
        Arc::downgrade(broker),
        Arc::downgrade(broker),
        Arc::downgrade(broker),
    );
    let pane = Pane {
        ask: x.prod.then(|| Ask {
            card: Box::new(move || {
                let (b, hop) = (asks.upgrade(), hop.clone());
                Box::pin(async move {
                    match b {
                        Some(b) => b.ask_x_server(hop, served == Mode::Full).await,
                        None => false,
                    }
                }) as Answer
            }),
            offer: Box::new(move |why| {
                if let Some(b) = offers.upgrade() {
                    let action = Some(NoteAction::StartXServer(why));
                    b.note_with(NoteLevel::Info, why.text(), action);
                }
            }),
        }),
        say: Box::new(move |line| {
            if let Some(b) = says.upgrade() {
                b.note(NoteLevel::Warn, line);
            }
        }),
    };
    // Its own cookie, not the grant's: the remote side never gets this one.
    let cookie = myxterm_ssh::x11::random_cookie()?;
    let own = Own::new(served, mark, cookie, x.launcher.clone(), pane);
    if !x.prod {
        link.has_own_x(&own);
    }
    broker.x_server(XServerSeat::new(&own, broker));
    Ok(X11Forwarding::to_own(mode, Arc::new(Served(own))))
}
