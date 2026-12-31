//! Tunnels tool tab (MobaXterm's MobaSSHTunnel, TUN-001): saved local / remote / dynamic (SOCKS) forwards, each
//! carried by a saved SSH session or an explicit `user@host`, with start/stop, live state, reconnect status, the
//! LAN-exposure warning, conflict warnings and "Open in browser" for web targets.
//!
//! The runners live as long as the app (the workspace keeps this entity when the tab is closed), so closing the tab
//! never drops a running tunnel. Two engines (TUN-004, issue #335): system OpenSSH (key or agent only, BatchMode;
//! ADR-0005) and the built-in engine, whose sign-in card (password, keyboard-interactive, MFA, host key) is drawn in
//! the tunnel's own row. Rules (design TUNNELS_SIGN_IN_335, Fable M1–M8):
//! - only a Start, Sign in or Retry pressed here asks anything; autostart and reconnects never do;
//! - one card on the page at a time; focus moves into it only while the page itself has focus, and goes back to the
//!   page when it is answered;
//! - PROD (the carrier or any hop): never autostarts, never reconnects by itself, and Start needs a second press
//!   (Esc disarms); a PROD tunnel that listens on the network also needs that press once per app run.

use crate::assets::icon;
use crate::auth_card::{AuthEvent, AuthPane};
use crate::select_text::{SelectText, list_text, page_text};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::{Workspace, env_plate, keycap, plate};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, Window, div,
    prelude::*, px,
};
use myxterm_l10n::tr;
use myxterm_sessions::{Entry, Kind as SessionKind};
use myxterm_tunnels::{
    Engine, Event, Kind, Reconnect, RunOptions, SshVia, State, Tunnel, TunnelStore, Tunnels, Via,
    Wait, conflicts,
};
use std::collections::HashMap;

struct Form {
    editing: Option<String>,
    name: Entity<TextInput>,
    port: Entity<TextInput>,
    target_host: Entity<TextInput>,
    target_port: Entity<TextInput>,
    destination: Entity<TextInput>,
    /// Search over saved SSH sessions for the carrier (UI review R2: no chip wall, no preselection).
    carrier_query: Entity<TextInput>,
    /// The user chose an explicit user@host instead of a saved session.
    other: bool,
    kind: Kind,
    /// Chosen saved session id (None = explicit destination).
    session: Option<String>,
    autostart: bool,
    /// The SSH client (TUN-004): follows the carrier on a new tunnel until the user picks one; an edit keeps it.
    engine: Engine,
    engine_chosen: bool,
    error: Option<String>,
}

/// PROD two-step (code review S5): a second press sooner than this is a double-click and confirms nothing.
const ARM_MIN: std::time::Duration = std::time::Duration::from_millis(500);
/// An arm older than this is gone: the next press arms again.
const ARM_MAX: std::time::Duration = std::time::Duration::from_secs(10);

/// What the page asks the workspace to do.
pub enum TunnelsEvent {
    /// "Remember this password" stored `credential` for saved session `session`: assign it (one sessions write).
    AssignCredential {
        session: String,
        /// Where that session led when the password was asked for ([`crate::place::of`]).
        made_for: String,
        credential: String,
        label: String,
    },
    /// Which program on this computer holds this port? (Network tools, Local ports)
    WhoHolds(u16),
}

impl gpui::EventEmitter<TunnelsEvent> for TunnelsView {}

pub struct TunnelsView {
    /// The page's scroll position and scrollbar (BUG-110).
    pub(crate) scroll: crate::page_scroll::PageScroll,
    store: Result<TunnelStore, String>,
    runner: Tunnels,
    /// Built-in-engine tunnels (TUN-004).
    builtin: myxterm_sshterm::tunnel::Runner,
    /// Sign-in panes of built-in tunnels started here, in the order they were started (the first one with a card
    /// is the one shown).
    panes: Vec<(String, Entity<AuthPane>, gpui::Subscription)>,
    /// PROD two-step: the tunnel whose Start was pressed once, and when.
    armed: Option<(String, std::time::Instant)>,
    /// Built-in tunnels whose credentials' details are being read before they start (code review C1).
    reading: std::collections::HashSet<String>,
    /// Tunnels whose pane asks, in the order they began to ask: the first is the card shown (code review C4).
    asked: Vec<String>,
    /// A PROD tunnel listening on the network was allowed in this app run.
    prod_network_allowed: bool,
    /// Tunnels whose carrier or any hop is PROD, by id (recomputed when sessions or tunnels change).
    prod: HashMap<String, bool>,
    states: HashMap<String, State>,
    last_log: HashMap<String, String>,
    sessions: Vec<Entry>,
    form: Option<Form>,
    confirm_delete: Option<String>,
    notice: Option<String>,
    /// The tunnel that just couldn't start, and why.
    refused: Option<(String, String)>,
    focus: FocusHandle,
    _events: gpui::Task<()>,
    _query_sub: Option<gpui::Subscription>,
}

impl Focusable for TunnelsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The page's texts that can be selected: its head, the list with its messages, the form and its "Through SSH" row.
const PAGE: &str = "tunnels";
const LIST: &str = "tunnels-list";
const FORM: &str = "tunnels-form";
const VIA: &str = "tunnels-via";

fn open_store() -> Result<TunnelStore, String> {
    let path = if std::env::var_os("MYXTERM_DEMO").is_some() {
        Some(crate::workspace::demo_dir().join("tunnels.toml"))
    } else {
        TunnelStore::default_path()
    };
    let path = path.ok_or(tr!("no home directory"))?;
    TunnelStore::load(path).map_err(|e| e.to_string())
}

/// The team has moved the session a tunnel goes through (TEAM-001), and this person hasn't taken the new place yet.
fn moved_by_team(sessions: &[Entry], id: &str) -> bool {
    let asks =
        |e: &Entry| (e.team.as_ref()).is_some_and(|m| m.ask == myxterm_sessions::Ask::Changed);
    sessions.iter().any(|e| e.id == id && asks(e))
}

fn moved_text() -> &'static str {
    tr!(
        "Your team has moved this session. The tunnel stays at the old place until you take the new one: open the session to decide."
    )
}

fn state_chip(state: &State) -> gpui::Div {
    let col = match state {
        State::Up => color::OK,
        State::Starting { .. } => color::ACCENT,
        State::Failed { .. } => color::ERROR,
        State::Stopped => color::TEXT_TERTIARY,
        State::Waiting {
            wait: Wait::SignIn | Wait::HostKey,
            ..
        } => color::WARN,
        State::Waiting { .. } => color::TEXT_TERTIARY,
    };
    plate(
        state.label().to_uppercase(),
        col,
        matches!(state, State::Up),
    )
}

impl TunnelsView {
    pub fn new(sessions: Vec<Entry>, cx: &mut Context<Self>) -> TunnelsView {
        // Close ssh masters left behind by a crash before anything starts (ADR-0005).
        let _ = myxterm_tunnels::reap_orphans(&RunOptions::default());
        Self::with_store(open_store(), sessions, cx)
    }

    fn with_store(
        store: Result<TunnelStore, String>,
        sessions: Vec<Entry>,
        cx: &mut Context<Self>,
    ) -> TunnelsView {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let opts = RunOptions::default();
        let tx2 = tx.clone();
        let runner = Tunnels::new(opts, move |e| {
            let _ = tx.unbounded_send(e);
        });
        let builtin = myxterm_sshterm::tunnel::Runner::new(move |e| {
            let _ = tx2.unbounded_send(e);
        });
        let events = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(e) = rx.try_recv() {
                    batch.push(e);
                }
                let ok = this.update(cx, |v, cx| {
                    for e in batch {
                        match e {
                            Event::State { id, state } => {
                                v.pane_after(&id, &state, cx);
                                v.states.insert(id, state);
                            }
                            Event::Log { id, line } => {
                                v.last_log.insert(id, line);
                            }
                        }
                    }
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        });
        let mut view = TunnelsView {
            scroll: crate::page_scroll::PageScroll::new(),
            store,
            runner,
            builtin,
            panes: Vec::new(),
            armed: None,
            reading: Default::default(),
            asked: Vec::new(),
            prod_network_allowed: false,
            prod: HashMap::new(),
            states: HashMap::new(),
            last_log: HashMap::new(),
            sessions,
            form: None,
            confirm_delete: None,
            notice: None,
            refused: None,
            focus: cx.focus_handle(),
            _events: events,
            _query_sub: None,
        };
        view.refresh_prod();
        view.autostart();
        view
    }

    /// Tunnels running now (each one stops when the app quits): the quit and restart guards count them (BUG-064).
    pub fn running_count(&self) -> usize {
        self.runner.running_ids().len() + self.builtin.running_ids().len()
    }

    /// The saved sessions changed (the workspace pushes every change, code review C3): the PROD map follows, and a
    /// PROD arm made under the old sessions is dropped.
    pub fn set_sessions(&mut self, sessions: Vec<Entry>, cx: &mut Context<Self>) {
        self.sessions = sessions;
        self.refresh_prod();
        self.armed = None;
        // Code review S1: a running tunnel whose carrier or a hop became PROD no longer reconnects by itself.
        for (id, prod) in &self.prod {
            if *prod {
                self.runner.hold_reconnect(id);
                self.builtin.set_prod(id, true);
            }
        }
        cx.notify();
    }

    /// Sync sent these sessions to another place (SYNC-001, code review N4). A person took that, and decided nothing about
    /// the tunnels through them: they no longer start or reconnect by themselves, and accept only this computer. One that
    /// is up goes on, where it was. `Err`: that couldn't be saved.
    pub fn rerouted(&mut self, sessions: &[String], cx: &mut Context<Self>) -> Result<(), String> {
        let store = self.store.as_mut().map_err(|e| e.clone())?;
        let ids = store.rerouted(sessions).map_err(|e| e.to_string())?;
        for id in ids {
            // Its Start was pressed for the old place.
            if self.reading.remove(&id)
                && let Some(t) = self.store.as_ref().ok().and_then(|s| s.get(&id))
            {
                self.notice = Some(tr!(
                    "\u{201c}{name}\u{201d} changed while its sign-in was read; it wasn't started. Start it again.",
                    name = t.name.as_str()
                ));
            }
            self.runner.hold_reconnect(&id);
            self.builtin.set_moved(&id);
            for (state, builtin) in [
                (self.runner.state(&id), false),
                (self.builtin.state(&id), true),
            ] {
                // It is on its way to the old place, or would go again.
                if state.is_active() && state != State::Up {
                    if builtin {
                        self.builtin.stop(&id);
                    } else {
                        self.runner.stop(&id);
                    }
                }
            }
        }
        self.armed = None;
        cx.notify();
        Ok(())
    }

    /// Which tunnels are PROD by their carrier or any hop (Fable M3).
    fn refresh_prod(&mut self) {
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        self.prod = store
            .tunnels()
            .iter()
            .map(|t| {
                (
                    t.id.clone(),
                    crate::ssh_tab::tunnel_is_prod(t, &self.sessions),
                )
            })
            .collect();
    }

    fn is_prod(&self, id: &str) -> bool {
        self.prod.get(id).copied().unwrap_or(false)
    }

    /// The reconnect policy of a tunnel: PROD never reconnects by itself (UI_SPEC §5, Fable M8).
    fn reconnect(&self, id: &str) -> Reconnect {
        Reconnect {
            enabled: !self.is_prod(id),
            ..self.runner.options().reconnect.clone()
        }
    }

    fn policy(&self, t: &Tunnel) -> myxterm_sshterm::tunnel::Policy {
        let wildcard = t
            .bind_host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_unspecified());
        myxterm_sshterm::tunnel::Policy {
            reconnect: self.reconnect(&t.id),
            prod: self.is_prod(&t.id),
            wildcard_listener: wildcard,
        }
    }

    /// Starts tunnels marked autostart, except PROD ones (by carrier or any hop, UI_SPEC §5) and, for the built-in
    /// engine, ones whose session runs a proxy command (Fable M6). Built-in ones start unattended: they ask nothing.
    fn autostart(&mut self) {
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        let plan = store.autostart_plan(&self.sessions);
        let builtin: Vec<Tunnel> = store
            .tunnels()
            .iter()
            .filter(|t| t.autostart && t.engine.here() == Engine::Builtin && !self.is_prod(&t.id))
            .cloned()
            .collect();
        for (id, carrier) in plan {
            if let (Ok(carrier), Some(t)) = (carrier, store.get(&id).cloned())
                && t.engine.here() == Engine::System
                && !self.is_prod(&id)
            {
                let policy = self.reconnect(&id);
                let _ = self.runner.start_with(&t, &carrier.ssh, policy);
            }
        }
        for t in builtin {
            if let Ok(plan) = crate::ssh_tab::tunnel_plan(&t, &self.sessions)
                && !plan.prod
            {
                let policy = self.policy(&t);
                let _ = self.builtin.start(&t, policy, None, plan.automatic());
            }
        }
    }

    /// The sign-in pane of tunnel `id`, if one is up.
    fn pane(&self, id: &str) -> Option<&Entity<AuthPane>> {
        self.panes.iter().find(|(i, ..)| i == id).map(|(_, p, _)| p)
    }

    /// The tunnel whose card is shown: the first one that began to ask and still asks (Fable M4: one card on the
    /// page; code review C4: a card that arrives later never replaces the one being answered).
    /// A tunnel keeps the front between its cards while it is still signing in (password, then the one-time code:
    /// Fable recheck S-b).
    fn front(&self, cx: &App) -> Option<String> {
        self.asked
            .iter()
            .find(|id| {
                self.pane(id).is_some_and(|p| {
                    p.read(cx).needs_attention()
                        || matches!(self.states.get(id.as_str()), Some(State::Starting { .. }))
                })
            })
            .cloned()
    }

    /// A tunnel's state changed. Its pane stays while it is starting (progress, cards), while it is up (not drawn:
    /// "Remember this password" reports after the keychain write, code review C5) and while it shows a host-key
    /// stop; otherwise it goes.
    fn pane_after(&mut self, id: &str, state: &State, cx: &App) {
        if !matches!(state, State::Starting { .. }) {
            self.asked.retain(|i| i != id);
        }
        if matches!(state, State::Starting { .. } | State::Up) {
            return;
        }
        // Dropping a pane answers any card still on it with Cancel.
        self.panes
            .retain(|(i, p, _)| i != id || p.read(cx).shows_hard_stop());
    }

    fn ssh_sessions(&self) -> Vec<&Entry> {
        self.sessions
            .iter()
            .filter(|e| e.kind == SessionKind::Ssh)
            .collect()
    }

    fn toggle(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.runner.state(id).is_active() || self.builtin.is_running(id) {
            // Stop is never gated (it reduces exposure).
            self.runner.stop(id);
            self.builtin.stop(id);
            self.armed = None;
        } else if self.reading.remove(id) {
            // Pressed again while its credentials are read: that cancels the start (Fable recheck R1).
            self.notice = Some(tr!("Start cancelled; nothing was sent.").to_string());
        } else {
            self.start_by_hand(id, window, cx);
        }
        cx.notify();
    }

    /// Start, Sign in, Start again or Retry pressed on the page: the one kind of attempt that may ask the user
    /// anything. PROD arms on the first press (Fable M8).
    fn start_by_hand(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.store.as_ref().ok().and_then(|s| s.get(id).cloned()) else {
            return;
        };
        let prod = self.is_prod(id);
        let network = t.allow_lan;
        let now = std::time::Instant::now();
        let confirmed = match &self.armed {
            Some((armed, at)) if armed == id => {
                let waited = now.duration_since(*at);
                // Code review S5: a double-click never confirms; an arm left for 10 s is gone.
                if waited < ARM_MIN {
                    return;
                }
                waited < ARM_MAX
            }
            _ => false,
        };
        if prod && !confirmed {
            self.armed = Some((id.to_string(), now));
            self.notice = Some(if network && !self.prod_network_allowed {
                tr!(
                    safety,
                    "PROD: \u{201c}{name}\u{201d} would accept connections from the network into a PROD host. Press Start again to allow network listeners for this app run and start it; Esc cancels.",
                    name = t.name.as_str()
                )
            } else {
                tr!(
                    safety,
                    "PROD: press Start again to start \u{201c}{name}\u{201d}; Esc cancels.",
                    name = t.name.as_str()
                )
            });
            return;
        }
        self.armed = None;
        if prod && network {
            self.prod_network_allowed = true;
        }
        self.notice = None;
        self.refused = None;
        let result = match t.engine.here() {
            Engine::System => match t.via.resolve(&self.sessions) {
                Ok(carrier) => {
                    let policy = self.reconnect(id);
                    self.runner
                        .start_with(&t, &carrier.ssh, policy)
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            },
            Engine::Builtin => {
                // The click that started it puts focus on the page, so the card may take it when it comes (M4). Only
                // here, right after the click: nothing later moves focus to the page.
                window.focus(&self.focus, cx);
                self.start_builtin(&t, window, cx)
            }
        };
        if let Err(e) = result {
            self.refused = Some((id.to_owned(), e.clone()));
            self.notice = Some(e);
        }
    }

    /// The user replaced the changed host key on the tunnel's card with "Replace key and connect": that press starts it
    /// again, on PROD too (HOST_KEY_REPLACE_R1 M7). A network listener into PROD not allowed in this app run yet still
    /// asks its own question first.
    fn start_after_replace(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.store.as_ref().ok().and_then(|s| s.get(id).cloned()) else {
            return;
        };
        if t.engine.here() != Engine::Builtin || self.builtin.is_running(id) {
            return;
        }
        if self.is_prod(id) && t.allow_lan && !self.prod_network_allowed {
            return self.start_by_hand(id, window, cx);
        }
        self.armed = None;
        self.notice = self.start_builtin(&t, window, cx).err();
    }

    /// A built-in tunnel started by hand: the details of the credentials it signs in with are read first, off the UI
    /// thread, as for a tab (code review C1); then its sign-in pane goes into its row.
    fn start_builtin(
        &mut self,
        t: &Tunnel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let plan = crate::ssh_tab::tunnel_plan(t, &self.sessions)?;
        let unread = plan.unread_credentials();
        if unread.is_empty() {
            return self.start_planned(t, &plan, window, cx);
        }
        let clicked = t.clone();
        let prod = self.is_prod(&t.id);
        self.reading.insert(t.id.clone());
        let rx = crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&unread));
        cx.spawn_in(window, async move |this, cx| {
            let read = rx.await.ok();
            let _ = this.update_in(cx, |v, window, cx| {
                v.after_read(&clicked, prod, read, window, cx);
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    /// The credential read of a start by hand ended (it may have waited on a keychain dialog). The start goes on only
    /// if it is still wanted and still what the user confirmed: not cancelled by a second press, the tunnel not
    /// edited (carrier, engine, ports) and its PROD state unchanged (Fable recheck R1). Otherwise nothing starts.
    fn after_read(
        &mut self,
        clicked: &Tunnel,
        prod: bool,
        read: Option<Result<(), String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reading.remove(&clicked.id) {
            return;
        }
        let stored = self
            .store
            .as_ref()
            .ok()
            .and_then(|s| s.get(&clicked.id))
            .cloned();
        if stored.as_ref() != Some(clicked) || self.is_prod(&clicked.id) != prod {
            self.notice = Some(tr!(
                "\u{201c}{name}\u{201d} changed while its sign-in was read; it wasn't started. Start it again.",
                name = clicked.name.as_str()
            ));
            return;
        }
        if let Some(Err(why)) = read {
            self.notice = Some(tr!(
                "\"{name}\": {why}; signing in without it.",
                name = clicked.name.as_str(),
                why = why
            ));
        }
        if self.builtin.is_running(&clicked.id) {
            return;
        }
        let started = crate::ssh_tab::tunnel_plan(clicked, &self.sessions)
            .and_then(|plan| self.start_planned(clicked, &plan, window, cx));
        if let Err(e) = started {
            self.refused = Some((clicked.id.clone(), e.clone()));
            self.notice = Some(e);
        }
    }

    fn start_planned(
        &mut self,
        t: &Tunnel,
        plan: &crate::ssh_tab::TunnelPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let first = plan.by_hand()?;
        let prod = plan.prod || self.is_prod(&t.id);
        let policy = self.policy(t);
        self.builtin
            .start(t, policy, Some(first.attempt), plan.automatic())
            .map_err(|e| e.to_string())?;
        self.attach_pane(&t.id, first.requests, prod, window, cx);
        Ok(())
    }

    /// The sign-in pane of tunnel `id`, drawn in its row, reading `requests`.
    fn attach_pane(
        &mut self,
        id: &str,
        requests: tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
        prod: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = self.focus.clone();
        let pane = cx.new(|cx| AuthPane::new(requests, prod, false, page, cx).inline());
        let owner = id.to_string();
        let sub = cx.subscribe_in(
            &pane,
            window,
            move |this, pane, ev: &AuthEvent, window, cx| {
                this.on_pane(&owner, pane, ev, window, cx)
            },
        );
        self.panes.retain(|(i, ..)| i != id);
        self.asked.retain(|i| i != id);
        self.panes.push((id.to_string(), pane, sub));
    }

    fn on_pane(
        &mut self,
        id: &str,
        pane: &Entity<AuthPane>,
        ev: &AuthEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            // Only a tab's failure card has these buttons.
            // A tunnel asks no password manager yet.
            AuthEvent::Pressed
            | AuthEvent::EditSession
            | AuthEvent::Details
            | AuthEvent::OpenCredentials => {}
            AuthEvent::Changed => {
                // C4: the order in which panes began to ask decides which card is shown.
                // A tunnel leaves the order when its sign-in ends (`pane_after`), not between two cards.
                if pane.read(cx).needs_attention() && !self.asked.iter().any(|i| i == id) {
                    self.asked.push(id.to_string());
                }
                // Fable M4: focus moves into a card only from the page itself (never from the form, a field, another
                // card or another tab), and only for the one card shown.
                if self.front(cx).as_deref() == Some(id)
                    && self.focus.is_focused(window)
                    && let Some(target) = pane.read(cx).focus_target(cx)
                {
                    window.focus(&target, cx);
                }
            }
            AuthEvent::CloseRequested => {
                self.panes.retain(|(i, ..)| i != id);
                self.asked.retain(|i| i != id);
            }
            AuthEvent::Remembered {
                session,
                made_for,
                credential,
                label,
            } => cx.emit(TunnelsEvent::AssignCredential {
                session: session.clone(),
                made_for: made_for.clone(),
                credential: credential.clone(),
                label: label.clone(),
            }),
            AuthEvent::Note(n) => {
                self.last_log.insert(id.to_string(), n.text.clone());
            }
            AuthEvent::KeyReplaced => self.start_after_replace(id, window, cx),
        }
        cx.notify();
    }

    fn field(placeholder: &str, value: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| TextInput::new(placeholder, value, cx).mono().max_len(256))
    }

    pub(crate) fn open_form(
        &mut self,
        editing: Option<Tunnel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing_engine = editing.is_some();
        let t = editing.clone().unwrap_or_default();
        let (destination, session) = match &t.via {
            Via::Ssh(v) => (v.destination.clone(), None),
            Via::Session(id) => (String::new(), Some(id.clone())),
        };
        let num = |p: Option<u16>| p.map(|p| p.to_string()).unwrap_or_default();
        let form = Form {
            editing: editing.map(|t| t.id),
            name: cx
                .new(|cx| TextInput::new(tr!("e.g. Grafana via bastion"), &t.name, cx).max_len(64)),
            port: Self::field("8080", &num((t.bind_port != 0).then_some(t.bind_port)), cx),
            target_host: Self::field(
                tr!("host as seen from the SSH server, e.g. 127.0.0.1"),
                t.target_host.as_deref().unwrap_or(""),
                cx,
            ),
            target_port: Self::field("80", &num(t.target_port), cx),
            other: !destination.is_empty(),
            destination: Self::field("user@ssh-server[:port]", &destination, cx),
            carrier_query: Self::field(tr!("Find a saved SSH session, or type user@host"), "", cx),
            kind: t.kind,
            // Never preselect a carrier: tunnelling through the wrong (e.g. PROD) host must be a deliberate choice.
            session,
            autostart: t.autostart,
            // An edit keeps the tunnel's engine (Fable M7); a new one follows the carrier until the user picks.
            engine: if editing_engine {
                t.engine.here()
            } else {
                Engine::Builtin
            },
            engine_chosen: editing_engine,
            error: None,
        };
        let q = form.carrier_query.clone();
        self._query_sub = Some(
            cx.subscribe(&q, |_, _, _: &crate::text_input::InputEvent, cx| {
                cx.notify()
            }),
        );
        window.focus(&form.name.focus_handle(cx), cx);
        self.form = Some(form);
        self.notice = None;
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.form.as_mut() else { return };
        let Ok(store) = self.store.as_mut() else {
            return;
        };
        let text = |e: &Entity<TextInput>| e.read(cx).text().trim().to_string();
        let port = |s: String, listen: bool| -> Result<Option<u16>, String> {
            if s.is_empty() {
                return Ok(None);
            }
            s.parse().map(Some).map_err(|_| {
                if listen {
                    tr!("listen port: `{s}` is not a port number", s = s)
                } else {
                    tr!("target port: `{s}` is not a port number", s = s)
                }
            })
        };
        let built = (|| -> Result<Tunnel, String> {
            let bind_port = port(text(&f.port), true)?.ok_or(tr!("listen port is required"))?;
            let via = match (&f.session, f.other) {
                (Some(id), _) => Via::Session(id.clone()),
                (None, true) => Via::Ssh(SshVia {
                    destination: text(&f.destination),
                    ..SshVia::default()
                }),
                // Typed `user@host` (or a host) in the search without picking a row: use it directly instead of
                // failing with "choose the server" (found in the lab test: it looked like a dead end).
                (None, false) if !text(&f.carrier_query).is_empty() => Via::Ssh(SshVia {
                    destination: text(&f.carrier_query),
                    ..SshVia::default()
                }),
                (None, false) => {
                    return Err(tr!("Choose the SSH server that carries the tunnel.").into());
                }
            };
            let mut t = Tunnel::new(&text(&f.name), f.kind, bind_port, via);
            if let Some(id) = &f.editing
                && let Some(old) = store.get(id)
            {
                t.id = id.clone();
                t.bind_host = old.bind_host.clone();
                t.allow_lan = old.allow_lan;
                t.group = old.group.clone();
            }
            if f.kind != Kind::Dynamic {
                let h = text(&f.target_host);
                t.target_host = (!h.is_empty()).then_some(h);
                t.target_port = port(text(&f.target_port), false)?;
            }
            t.autostart = f.autostart;
            t.engine = match f.editing.as_ref().and_then(|id| store.get(id)) {
                Some(old) => old.engine.saved_as(f.engine),
                None => f.engine,
            };
            t.validate().map_err(|e| e.to_string())?;
            Ok(t)
        })();
        let result = built.and_then(|t| {
            let name = t.name.clone();
            if t.id.is_empty() {
                store
                    .add(t)
                    .map(|_| tr!("Saved \u{201c}{name}\u{201d}.", name = name))
            } else {
                store
                    .update(t)
                    .map(|_| tr!("Updated \u{201c}{name}\u{201d}.", name = name))
            }
            .map_err(|e| e.to_string())
        });
        match result {
            Ok(msg) => {
                self.form = None;
                self.notice = Some(msg);
                self.refresh_prod();
                self.armed = None;
                window.focus(&self.focus, cx);
            }
            Err(e) => f.error = Some(e),
        }
        cx.notify();
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.confirm_delete.as_deref() != Some(id) {
            self.confirm_delete = Some(id.to_string());
            cx.notify();
            return;
        }
        self.confirm_delete = None;
        self.armed = None;
        self.runner.stop(id);
        self.builtin.stop(id);
        self.panes.retain(|(i, ..)| i != id);
        if let Ok(store) = self.store.as_mut()
            && let Err(e) = store.remove(id)
        {
            self.notice = Some(tr!("Couldn't delete: {e}", e = e));
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_none() {
            return;
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.form = None;
                window.focus(&self.focus, cx);
            }
            "enter" => self.save(window, cx),
            "tab" if ev.keystroke.modifiers.shift => window.focus_prev(cx),
            "tab" => window.focus_next(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn chip(
        id: impl Into<gpui::ElementId>,
        on: bool,
        label: impl Into<gpui::SharedString>,
    ) -> gpui::Stateful<gpui::Div> {
        crate::workspace::focusable_flat(div().id(id))
            .h(px(26.0))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .border_1()
            .border_color(c(if on {
                color::ACCENT
            } else {
                color::SEPARATOR_STRONG
            }))
            .when(on, |d| d.bg(c(color::SELECTED)))
            .hover(|s| s.bg(c(color::HOVER)))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(label.into())
    }

    /// "Through SSH": the chosen carrier as a summary with Change, or a search over saved SSH sessions.
    fn carrier_picker(&self, f: &Form, cx: &mut Context<Self>) -> gpui::Div {
        if let Some(e) = f
            .session
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|e| e.id == id))
        {
            return div()
                .flex()
                .items_center()
                .gap_2()
                .child(icon("server", 14.0, color::TEXT_SECONDARY))
                .child(
                    div()
                        .text_color(c(color::TEXT))
                        .child(page_text(VIA, e.name.clone())),
                )
                .children(e.environment.as_deref().map(|env| env_plate(env, true)))
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(page_text(VIA, e.label())),
                )
                .child(
                    Self::chip("via-change", false, tr!(ctx = "tunnel carrier", "Change"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(f) = this.form.as_mut() {
                                f.session = None;
                                f.other = false;
                                window.focus(&f.carrier_query.focus_handle(cx), cx);
                            }
                            cx.notify();
                        })),
                );
        }
        if f.other {
            return div().flex().items_center().gap_2().child(
                Self::chip("via-saved", false, tr!("Use a saved session instead")).on_click(
                    cx.listener(|this, _, window, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.other = false;
                            window.focus(&f.carrier_query.focus_handle(cx), cx);
                        }
                        cx.notify();
                    }),
                ),
            );
        }
        let q = f.carrier_query.read(cx).text();
        let mut ranked: Vec<(i32, &Entry)> = self
            .ssh_sessions()
            .into_iter()
            .filter_map(|e| {
                let hay = format!("{} {} {}", e.name, e.label(), e.folder.join(" "));
                crate::palette::fuzzy_score(&q, &hay).map(|s| (s, e))
            })
            .collect();
        ranked.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        let mut list = div().flex().flex_col().gap(px(2.0)).pt_1();
        for (row, (_, e)) in ranked.iter().take(6).enumerate() {
            let id = e.id.clone();
            list = list.child(
                crate::workspace::focusable_flat(div().id(("via", row)))
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let engine = this.sessions.iter().find(|e| e.id == id).map(|e| {
                            match e.ssh.engine() {
                                myxterm_sessions::Engine::Builtin => Engine::Builtin,
                                myxterm_sessions::Engine::System => Engine::System,
                            }
                        });
                        if let Some(f) = this.form.as_mut() {
                            f.session = Some(id.clone());
                            f.other = false;
                            // Fable M7: a new tunnel signs in like its session's tabs unless the user chose.
                            if !f.engine_chosen
                                && let Some(e) = engine
                            {
                                f.engine = e;
                            }
                        }
                        cx.notify();
                    }))
                    .child(icon("server", 14.0, color::TEXT_SECONDARY))
                    .child(div().text_color(c(color::TEXT)).child(e.name.clone()))
                    // ENV_COLOUR_R1 §2.1: the list form (PROD plate, quiet marker, label), as in every list.
                    .children(crate::workspace::env_marker(e.environment.as_deref()))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_end()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(e.label()),
                    ),
            );
        }
        let typed = q.trim().to_string();
        if typed.contains('@') {
            list = list.child(
                Self::chip(
                    "via-typed",
                    false,
                    tr!("Use {typed} directly", typed = typed),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.other = true;
                        f.session = None;
                        if !f.engine_chosen {
                            f.engine = Engine::Builtin;
                        }
                        let t = typed.clone();
                        f.destination.update(cx, |d, cx| d.set_text(&t, cx));
                    }
                    cx.notify();
                })),
            );
        } else if ranked.is_empty() {
            list = list.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(page_text(
                        VIA,
                        tr!(
                            "No saved SSH session matches. Type user@host to use a server directly."
                        ),
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .child(f.carrier_query.clone())
            .child(list)
    }

    fn form_view(&self, f: &Form, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = |label: SelectText, control: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_h(px(32.0))
                .child(
                    div()
                        .w(px(140.0))
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let mut kinds = div().flex().gap_2();
        for (k, id, label) in [
            // Short labels: the long ones ran past the form at 1280 px (lab test). The hint under the row explains.
            (Kind::Local, "t-kind-local", tr!("Local → remote")),
            (Kind::Remote, "t-kind-remote", tr!("Remote → local")),
            (Kind::Dynamic, "t-kind-dynamic", tr!("SOCKS proxy")),
        ] {
            kinds = kinds.child(Self::chip(id, f.kind == k, label).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.kind = k;
                    }
                    cx.notify();
                },
            )));
        }
        let carriers = self.carrier_picker(f, cx);
        let autostart = f.autostart;
        let mut d = div()
            .on_key_down(cx.listener(Self::on_key))
            .p_4()
            .rounded(px(8.0))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(page_text(
                        FORM,
                        if f.editing.is_some() {
                            tr!(ctx = "tunnel form title", "Edit tunnel")
                        } else {
                            tr!(ctx = "tunnel form title", "New tunnel")
                        },
                    )),
            )
            .child(row(
                page_text(FORM, tr!(ctx = "tunnel form", "Name")),
                f.name.clone().into_any_element(),
            ))
            .child(row(
                page_text(FORM, tr!(ctx = "tunnel form", "Type")),
                kinds.into_any_element(),
            ))
            .child(row(
                page_text(FORM, tr!("Listen port")),
                div().w(px(110.0)).child(f.port.clone()).into_any_element(),
            ));
        if f.kind != Kind::Dynamic {
            d = d.child(row(
                page_text(FORM, tr!(ctx = "tunnel form", "Target")),
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(f.target_host.clone()))
                    .child(div().w(px(90.0)).child(f.target_port.clone()))
                    .into_any_element(),
            ));
        }
        d = d.child(row(
            page_text(FORM, tr!("Through SSH")),
            carriers.into_any_element(),
        ));
        if f.other {
            d = d.child(row(
                page_text(FORM, tr!("SSH server")),
                f.destination.clone().into_any_element(),
            ));
        }
        let mut engines = div().flex().flex_wrap().gap_2();
        for (e, id, label) in [
            (
                Engine::Builtin,
                "t-engine-builtin",
                tr!("Built-in SSH: password, MFA, key or agent"),
            ),
            (
                Engine::System,
                "t-engine-system",
                tr!("System OpenSSH: key or agent, reads ~/.ssh/config"),
            ),
        ] {
            engines = engines.child(Self::chip(id, f.engine == e, label).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.engine = e;
                        f.engine_chosen = true;
                    }
                    cx.notify();
                },
            )));
        }
        if !crate::edition::STORE {
            d = d.child(row(
                page_text(FORM, tr!(ctx = "tunnel form", "Sign in with")),
                engines.into_any_element(),
            ));
        }
        let system_session = f
            .session
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|e| e.id == id))
            .is_some_and(|e| e.ssh.engine() == myxterm_sessions::Engine::System);
        if f.engine == Engine::Builtin && system_session {
            d = d.child(row(
page_text(FORM, ""),
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child(page_text(FORM, tr!(
                        "This session uses system OpenSSH. The built-in engine takes only IdentityAgent from ~/.ssh/config: a host alias or ProxyJump set only there isn't used, and the host's key is checked against MyXterm's known hosts."
                    )))
                    .into_any_element(),
            ));
        }
        if f.engine == Engine::Builtin && f.session.is_none() {
            d = d.child(row(
page_text(FORM, ""),
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(page_text(FORM, tr!(
                        "Without a saved session a password can't be remembered: automatic starts and reconnects then wait for you to sign in."
                    )))
                    .into_any_element(),
            ));
        }
        d.child(row(
            page_text(FORM, ""),
            div()
                .id("t-autostart")
                .flex()
                .items_center()
                .gap_2()
                .text_color(c(color::TEXT))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.autostart = !f.autostart;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .size(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .border_1()
                        .border_color(c(if autostart {
                            color::ACCENT
                        } else {
                            color::CONTROL_BORDER
                        }))
                        .when(autostart, |d| {
                            d.bg(c(color::ACCENT))
                                .child(icon("check", 12.0, color::ON_FILL))
                        }),
                )
                .child(tr!(
                    safety,
                    "Start when MyXterm opens (never for PROD sessions)"
                ))
                .into_any_element(),
        ))
        .when_some(f.error.clone(), |d, e| {
            d.child(div().text_color(c(color::ERROR)).child(page_text(FORM, e)))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(keycap("↩"))
                        .child(format!(" {}   ", tr!(ctx = "tunnel form hint", "save")))
                        .child(keycap("esc"))
                        .child(format!(
                            " {}   \u{b7} {}",
                            tr!(ctx = "tunnel form hint", "cancel"),
                            tr!("listens on 127.0.0.1 only")
                        )),
                )
                .child(
                    Workspace::button(
                        "t-cancel",
                        "close",
                        tr!(ctx = "tunnel form", "Cancel"),
                        false,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.form = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
                )
                .child(
                    Workspace::button("t-save", "check", tr!("Save tunnel"), true)
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                ),
        )
        .into_any_element()
    }
}

/// The port of this computer that another program holds, when that is `why` the tunnel doesn't listen.
fn taken_port(t: &Tunnel, why: &str) -> Option<u16> {
    let ours = t.kind != Kind::Remote && t.bind_port != 0;
    // l10n: not-ui the words of the system and of the tunnel engine
    let taken = why.to_ascii_lowercase().contains("already in use");
    (ours && taken).then_some(t.bind_port)
}

impl Render for TunnelsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex_1().flex().flex_col().gap_3();
        if let Some(n) = &self.notice {
            body = body.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(page_text(LIST, n.clone())),
            );
        }
        if let Some(f) = &self.form {
            body = body.child(self.form_view(f, cx));
        }
        match &self.store {
            Err(e) => {
                body = body.child(div().text_color(c(color::WARN)).child(page_text(
                    LIST,
                    tr!(
                        "Saved tunnels couldn't be read: {e}. The file was left untouched.",
                        e = e
                    ),
                )))
            }
            Ok(store) if store.tunnels().is_empty() && self.form.is_none() => {
                // DES-007 §5.12: the empty state carries the action itself (the header button hides meanwhile).
                body = body.child(Workspace::empty_state(
                    "link",
                    tr!("No tunnels yet"),
                    tr!("Forward a remote port to this computer (e.g. a database or a web console behind a bastion), or run a SOCKS proxy."),
                    Workspace::button("t-new-empty", "plus", tr!(ctx = "tunnels page", "New tunnel"), true)
                                    .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx))),
                ))
            }
            Ok(store) => {
                let clashes = conflicts(store.tunnels());
                for (i, cl) in clashes.iter().enumerate() {
                    body = body.child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded(px(6.0))
                            .bg(c(color::SURFACE))
                            .text_color(c(color::WARN))
                            .child(list_text(LIST, i, tr!("Conflict: {cl}", cl = cl))),
                    );
                }
                let front = self.front(cx);
                let mut list = div()
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(c(color::SEPARATOR))
                    .overflow_hidden();
                for (i, t) in store.tunnels().iter().enumerate() {
                    let row = clashes.len() + i;
                    let state = self.states.get(&t.id).cloned().unwrap_or(State::Stopped);
                    let active = state.is_active();
                    let carrier = match &t.via {
                        Via::Session(id) => self
                            .sessions
                            .iter()
                            .find(|e| &e.id == id)
                            .map_or_else(|| tr!("missing session").to_string(), |e| e.name.clone()),
                        Via::Ssh(v) => v.destination.clone(),
                    };
                    let moved =
                        matches!(&t.via, Via::Session(id) if moved_by_team(&self.sessions, id));
                    let (id1, id2, id3, edit) =
                        (t.id.clone(), t.id.clone(), t.id.clone(), t.clone());
                    let url = t.browser_url().filter(|_| matches!(state, State::Up));
                    let confirming = self.confirm_delete.as_deref() == Some(t.id.as_str());
                    let detail = match &state {
                        State::Failed { reason, .. } | State::Waiting { reason, .. } => {
                            Some(reason.clone())
                        }
                        _ => None,
                    };
                    let refused = self.refused.as_ref().filter(|(id, _)| *id == t.id);
                    let taken = [detail.as_deref(), refused.map(|(_, e)| e.as_str())]
                        .into_iter()
                        .flatten()
                        .find_map(|why| taken_port(t, why));
                    let prod = self.is_prod(&t.id);
                    // An up tunnel's pane is kept (C5) but not drawn.
                    let sign_in = self
                        .pane(&t.id)
                        .filter(|_| state != State::Up)
                        .cloned()
                        .map(|p| {
                            let shown = front.as_deref() == Some(t.id.as_str())
                                || !p.read(cx).needs_attention();
                            (p, shown)
                        });
                    list = list.child(
                        crate::reveal::row(div().id(("tun", i)))
                            .px_3()
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .bg(c(color::SURFACE))
                            .when(i > 0, |d| d.border_t_1().border_color(c(color::SEPARATOR)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(state_chip(&state))
                                    .when(prod, |d| d.child(env_plate("PROD", true)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_color(c(color::TEXT))
                                                    .child(list_text(LIST, row, t.name.clone())),
                                            )
                                            .child(
                                                div()
                                                    .font_family(theme::MONO_FONT)
                                                    .text_size(px(size::CAPTION))
                                                    .text_color(c(color::TEXT_TERTIARY))
                                                    .child(list_text(LIST, row, tr!(
                                                        "{summary} · via {carrier}",
                                                        summary = t.summary(),
                                                        carrier = carrier
                                                    ))),
                                            )
                                            .when(moved, |d| {
                                                d.child(
                                                    div()
                                                        .debug_selector(move || {
                                                            format!("tun-moved-{i}")
                                                        })
                                                        .text_size(px(size::CAPTION))
                                                        .text_color(c(color::WARN))
                                                        .child(moved_text()),
                                                )
                                            }),
                                    )
                                    .when_some(url, |d, url| {
                                        d.child(
                                            Workspace::button(
                                                "t-open",
                                                "globe",
                                                tr!(ctx = "tunnels", "Open"),
                                                false,
                                            )
                                            .id(("open", i))
                                            .h(px(28.0))
                                            .on_click(
                                                cx.listener(move |_, _, _, cx| cx.open_url(&url)),
                                            ),
                                        )
                                    })
                                    .child(
                                        Workspace::button(
                                            "t-run",
                                            if active { "close" } else { "plug" },
                                            match &state {
                                                _ if active => tr!(ctx = "tunnels", "Stop"),
                                                _ if self.armed.as_ref().is_some_and(|(a, at)| {
                                                    *a == t.id && at.elapsed() < ARM_MAX
                                                }) =>
                                                {
                                                    tr!(button, ctx = "tunnels", "Press again")
                                                }
                                                State::Waiting {
                                                    wait: Wait::SignIn | Wait::HostKey,
                                                    ..
                                                } => tr!(ctx = "tunnels", "Sign in"),
                                                _ => tr!(ctx = "tunnels", "Start"),
                                            },
                                            !active,
                                        )
                                        .id(("run", i))
                                        .h(px(28.0))
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.toggle(&id1, window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        Workspace::button(
                                            "t-edit",
                                            "gear",
                                            tr!(ctx = "tunnels", "Edit"),
                                            false,
                                        )
                                        .id(("edit", i))
                                        .h(px(28.0))
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_form(Some(edit.clone()), window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        Workspace::button(
                                            "t-del",
                                            "close",
                                            if confirming {
                                                tr!(button, ctx = "tunnels", "Click to delete")
                                            } else {
                                                tr!(button, ctx = "tunnels", "Delete")
                                            },
                                            false,
                                        )
                                        .id(("del", i))
                                        .h(px(28.0))
                                        .when(confirming, |d| d.text_color(c(color::ERROR)))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.delete(&id2, cx)
                                            }),
                                        ),
                                    ),
                            )
                            .when_some(sign_in, |d, (pane, shown)| {
                                if shown {
                                    d.child(
                                        div()
                                            .pl_1()
                                            .text_size(px(size::CAPTION))
                                            .text_color(c(color::TEXT_SECONDARY))
                                            .child(list_text(LIST, row, tr!(
                                                "Sign-in for tunnel \u{201c}{name}\u{201d}",
                                                name = t.name.as_str()
                                            ))),
                                    )
                                    .child(pane)
                                } else {
                                    d.child(
                                        div()
                                            .pl_1()
                                            .text_size(px(size::CAPTION))
                                            .text_color(c(color::TEXT_SECONDARY))
                                            .child(list_text(LIST, row, tr!(
                                                "Waiting to ask for sign-in: another tunnel is asking first."
                                            ))),
                                    )
                                }
                            })
                            .children(taken.map(|port| {
                                div().flex().child(
                                    Workspace::button_kind(
                                        "t-who",
                                        "search",
                                        tr!("What uses port {port}?", port = port),
                                        crate::workspace::ButtonKind::Secondary,
                                    )
                                    .id(("who", i))
                                    .debug_selector(move || format!("tunnel-who-{i}"))
                                    .on_click(cx.listener(
                                        move |_, _, _, cx| cx.emit(TunnelsEvent::WhoHolds(port)),
                                    )),
                                )
                            }))
                            .when_some(detail, |d, r| {
                                d.child(
                                    div()
                                        .pl_1()
                                        .text_size(px(size::CAPTION))
                                        .text_color(c(color::ERROR))
                                        .child(list_text(LIST, row, r)),
                                )
                            })
                            .when_some(
                                self.last_log
                                    .get(&id3)
                                    // Stopped by hand: "Listening on …" isn't true any more.
                                    .filter(|_| !matches!(state, State::Up | State::Stopped))
                                    .cloned(),
                                |d, l| {
                                    d.child(
                                        div()
                                            .pl_1()
                                            .font_family(theme::MONO_FONT)
                                            .text_size(px(size::CAPTION))
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(list_text(LIST, row, l)),
                                    )
                                },
                            ),
                    );
                }
                body = body.child(list);
            }
        }
        let page = div()
            .id("tunnels")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && this.armed.take().is_some() {
                    this.notice = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .size_full()
            .overflow_y_scroll()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .flex()
            .justify_center()
            .items_start() // BUG-098: the page keeps its own height, so it scrolls
            .child(
                div()
                    .w_full()
                    .max_w(px(size::TOOL_PAGE))
                    .px_6()
                    .py_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(20.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c(color::TEXT))
                                            .child(page_text(PAGE, tr!(ctx = "tunnels page", "Tunnels"))),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(size::UI_SECONDARY))
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .child(page_text(PAGE, tr!("SSH port forwarding. Tunnels keep running when this tab is closed; they stop when MyXterm quits."))),
                                    ),
                            )
                            .when(
                                self.form.is_none()
                                    && self.store.as_ref().is_ok_and(|st| !st.tunnels().is_empty()),
                                |d| {
                                d.child(
                                    Workspace::button("t-new", "plus", tr!(ctx = "tunnels page", "New tunnel"), true)
                                        .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx))),
                                )
                            }),
                    )
                    .child(body),
            );
        // BUG-110: the scroll position and the scrollbar.
        self.scroll.wrap(page)
    }
}

/// Fable TUNNELS_SIGN_IN M4 on GPUI's test platform: one card on the page at a time, and a card takes focus only
/// from the page itself (never from a field the user is typing into, never for a second tunnel).
#[cfg(test)]
mod ui_tests {
    use super::*;
    use gpui::TestAppContext;
    use myxterm_ssh::{HopLabel, HostKey, Prompt, PromptKind};
    use myxterm_sshterm::{Ask, Card, RememberOffer, Request};

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";

    #[test]
    fn a_taken_port_is_named_only_for_this_computer() {
        let via = Via::Session("s".into());
        let mut t = Tunnel::new("db", Kind::Local, 8080, via);
        let real = myxterm_tunnels::StartError::PortInUse {
            host: "127.0.0.1".into(),
            port: 8080,
        };
        assert_eq!(taken_port(&t, &real.to_string()), Some(8080));
        assert_eq!(
            taken_port(&t, "Address already in use (os error 48)"),
            Some(8080)
        );
        assert_eq!(taken_port(&t, "connection refused"), None);
        t.kind = Kind::Remote;
        assert_eq!(
            taken_port(&t, &real.to_string()),
            None,
            "a port of the server"
        );
    }

    fn password(host: &str) -> Card {
        let key = HostKey::from_openssh(KEY).expect("test key");
        let ask = Ask::Ssh(Box::new(Prompt {
            hop: HopLabel {
                index: 0,
                count: 1,
                host: host.into(),
                port: 22,
                user: "ops".into(),
            },
            kind: PromptKind::Password,
            attempt: 1,
            host_key: key,
            host_key_status: None,
            host_key_first_use: false,
            after_partial_success: false,
        }));
        Card::for_test(ask, None, RememberOffer::None).0
    }

    fn hop() -> HopLabel {
        HopLabel {
            index: 0,
            count: 1,
            host: "a.lab.example".into(),
            port: 22,
            user: "ops".into(),
        }
    }

    fn focused_in(pane: &Entity<AuthPane>, cx: &mut gpui::VisualTestContext) -> bool {
        cx.update(|window, cx| {
            pane.read(cx)
                .focus_target(cx)
                .is_some_and(|f| f.is_focused(window))
        })
    }

    /// Code review C4: a tunnel started earlier whose card arrives later never replaces the card being answered.
    #[gpui::test]
    fn a_later_card_never_replaces_the_one_being_answered(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        let (tx_slow, rx_slow) = tokio::sync::mpsc::channel(8);
        let (tx_fast, rx_fast) = tokio::sync::mpsc::channel(8);
        cx.update(|window, cx| {
            v.update(cx, |v, cx| {
                // Started first, asks last (a jump host in front of it).
                v.attach_pane("slow", rx_slow, false, window, cx);
                v.attach_pane("fast", rx_fast, false, window, cx);
                window.focus(&v.focus, cx);
            })
        });
        tx_fast
            .try_send(Request::Card(password("fast.lab.example")))
            .expect("queue");
        cx.run_until_parked();
        let (slow, fast) = v.read_with(cx, |v, _| (v.panes[0].1.clone(), v.panes[1].1.clone()));
        assert!(focused_in(&fast, cx));
        tx_slow
            .try_send(Request::Card(password("slow.lab.example")))
            .expect("queue");
        cx.run_until_parked();
        assert_eq!(
            v.read_with(cx, |v, cx| v.front(cx)),
            Some("fast".to_string())
        );
        assert!(
            focused_in(&fast, cx),
            "focus stays in the card being answered"
        );
        assert!(!focused_in(&slow, cx));
    }

    /// Code review C5: "Remember this password" reports after the keychain write, which may come after the tunnel is
    /// up: the pane is kept (not drawn) while it is up, so the credential is still assigned to the session.
    #[gpui::test]
    fn remember_this_password_still_assigns_after_the_tunnel_is_up(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        let got: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
        let seen = got.clone();
        cx.update(|_, cx| {
            cx.subscribe(&v, move |_, ev: &TunnelsEvent, _| match ev {
                TunnelsEvent::AssignCredential { credential, .. } => {
                    seen.borrow_mut().push(credential.clone())
                }
                TunnelsEvent::WhoHolds(_) => {}
            })
            .detach()
        });
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        cx.update(|window, cx| v.update(cx, |v, cx| v.attach_pane("a", rx, false, window, cx)));
        v.update(cx, |v, cx| v.pane_after("a", &State::Up, cx));
        tx.try_send(Request::Remembered {
            hop: hop(),
            session: "s-1".into(),
            made_for: "there".into(),
            credential: "cred-1".into(),
            label: "ops@a".into(),
        })
        .expect("queue");
        cx.run_until_parked();
        assert_eq!(*got.borrow(), ["cred-1"]);
        v.update(cx, |v, cx| v.pane_after("a", &State::Stopped, cx));
        assert!(
            v.read_with(cx, |v, _| v.pane("a").is_none()),
            "gone once stopped"
        );
    }

    /// Fable recheck R1: the start that follows a slow credential read goes on only if nothing changed: a second
    /// press cancelled it, the tunnel was edited (here: to the system engine) or it became PROD; then nothing starts.
    #[gpui::test]
    fn a_start_waiting_on_its_credentials_starts_nothing_once_cancelled_or_changed(
        cx: &mut TestAppContext,
    ) {
        let dir = std::env::temp_dir().join(format!("myxterm-tunnels-r1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut store = TunnelStore::load(dir.join("tunnels.toml")).expect("store");
        let mut t = Tunnel::new(
            "web",
            Kind::Local,
            18081,
            Via::Ssh(SshVia {
                destination: "ops@127.0.0.1:9".into(),
                ..Default::default()
            }),
        );
        t.target_host = Some("127.0.0.1".into());
        t.target_port = Some(80);
        t.engine = Engine::Builtin;
        let id = store.add(t).expect("add");
        let clicked = store.get(&id).cloned().expect("tunnel");
        let (v, cx) =
            cx.add_window_view(|_, cx| TunnelsView::with_store(Ok(store), Vec::new(), cx));
        let started = |v: &Entity<TunnelsView>, cx: &mut gpui::VisualTestContext| {
            v.read_with(cx, |v, _| {
                v.builtin.is_running(&id) || v.pane(&id).is_some()
            })
        };

        // Pressed again while reading: cancelled.
        cx.update(|window, cx| {
            v.update(cx, |v, cx| {
                v.reading.insert(id.clone());
                v.toggle(&id, window, cx);
                v.after_read(&clicked, false, Some(Ok(())), window, cx);
            })
        });
        assert!(!started(&v, cx), "a cancelled start never runs");

        // Became PROD while reading: nothing starts on that one press.
        cx.update(|window, cx| {
            v.update(cx, |v, cx| {
                v.reading.insert(id.clone());
                v.prod.insert(id.clone(), true);
                v.after_read(&clicked, false, Some(Ok(())), window, cx);
                v.prod.clear();
            })
        });
        assert!(
            !started(&v, cx),
            "a tunnel that became PROD needs its two presses"
        );
        assert!(v.read_with(cx, |v, _| {
            v.notice
                .as_deref()
                .is_some_and(|n| n.contains("wasn't started"))
        }));

        // Edited to the system engine while reading: not started on the built-in runner.
        let mut edited = clicked.clone();
        edited.engine = Engine::System;
        cx.update(|window, cx| {
            v.update(cx, |v, cx| {
                if let Ok(s) = v.store.as_mut() {
                    s.update(edited).expect("update");
                }
                v.reading.insert(id.clone());
                v.after_read(&clicked, false, Some(Ok(())), window, cx);
            })
        });
        assert!(
            !started(&v, cx),
            "an edited tunnel isn't started as it was before the edit"
        );
    }

    fn view(cx: &mut TestAppContext) -> (Entity<TunnelsView>, &mut gpui::VisualTestContext) {
        let dir = std::env::temp_dir().join(format!("myxterm-tunnels-ui-{}", std::process::id()));
        let store = TunnelStore::load(dir.join("tunnels.toml")).map_err(|e| e.to_string());
        cx.add_window_view(|_, cx| TunnelsView::with_store(store, Vec::new(), cx))
    }

    #[gpui::test]
    fn a_card_takes_focus_only_from_the_page_and_only_one_shows(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        let (tx_a, rx_a) = tokio::sync::mpsc::channel(8);
        let (tx_b, rx_b) = tokio::sync::mpsc::channel(8);
        cx.update(|window, cx| {
            v.update(cx, |v, cx| {
                v.attach_pane("a", rx_a, false, window, cx);
                v.attach_pane("b", rx_b, true, window, cx);
                window.focus(&v.focus, cx);
            })
        });
        // Tunnel a's card arrives while the page has focus: it takes it.
        tx_a.try_send(Request::Card(password("a.lab.example")))
            .expect("queue");
        cx.run_until_parked();
        let (pane_a, pane_b) = v.read_with(cx, |v, _| (v.panes[0].1.clone(), v.panes[1].1.clone()));
        let in_a = cx.update(|window, cx| {
            pane_a
                .read(cx)
                .focus_target(cx)
                .is_some_and(|f| f.is_focused(window))
        });
        assert!(in_a, "the first card takes focus from the page");
        // Tunnel b's card arrives while the user types into a's card: focus stays, b waits behind a.
        tx_b.try_send(Request::Card(password("b.lab.example")))
            .expect("queue");
        cx.run_until_parked();
        let still_a = cx.update(|window, cx| {
            pane_a
                .read(cx)
                .focus_target(cx)
                .is_some_and(|f| f.is_focused(window))
        });
        assert!(still_a, "a second card never takes focus");
        assert_eq!(v.read_with(cx, |v, cx| v.front(cx)), Some("a".to_string()));
        assert!(pane_b.read_with(cx, |p, _| p.needs_attention()));

        // A form field has focus when a card arrives: it stays there.
        let field = cx.update(|window, cx| {
            let f = cx.new(|cx| TextInput::new("", "", cx));
            window.focus(&f.focus_handle(cx), cx);
            f
        });
        let (tx_c, rx_c) = tokio::sync::mpsc::channel(8);
        cx.update(|window, cx| v.update(cx, |v, cx| v.attach_pane("c", rx_c, false, window, cx)));
        v.update(cx, |v, _| v.panes.retain(|(i, ..)| i == "c"));
        tx_c.try_send(Request::Card(password("c.lab.example")))
            .expect("queue");
        cx.run_until_parked();
        let kept = cx.update(|window, cx| field.focus_handle(cx).is_focused(window));
        assert!(kept, "a card never takes focus from a field");
    }

    /// Name, address and error of a tunnel can be marked and copied.
    #[gpui::test]
    fn a_tunnel_can_be_selected_and_copied(cx: &mut TestAppContext) {
        use crate::select_text::testing::mark_and_copy;
        cx.update(crate::select_text::init);
        let (v, cx) = view(cx);
        cx.simulate_resize(gpui::size(px(1000.0), px(900.0)));
        let via = Via::Ssh(myxterm_tunnels::SshVia {
            destination: "ops@bastion.example".into(),
            ..Default::default()
        });
        let t = Tunnel::new("web console", Kind::Dynamic, 1080, via);
        let line = format!("{} \u{b7} via ops@bastion.example", t.summary());
        v.update(cx, |v, cx| {
            let id = v.store.as_mut().expect("store").add(t).expect("saved");
            let state = State::Failed {
                reason: "exit 255".into(),
                attempt: 1,
                retry_in: None,
            };
            v.states.insert(id.clone(), state);
            v.last_log.insert(id, "connection refused".into());
            cx.notify();
        });
        assert_eq!(mark_and_copy(&line, cx), line);
        assert_eq!(
            mark_and_copy("connection refused", cx),
            "connection refused"
        );
        let dir = std::env::temp_dir().join(format!("myxterm-tunnels-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
