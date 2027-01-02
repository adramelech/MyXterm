//! **Add grant…** (MCP-001 step 3d, design 1.4): one client, one built-in SSH profile, a lifetime up to the class
//! maximum. The pin is the live profile with every hop's key from a human connection in this run (step-3 review M4);
//! the sheet shows all of it (review M5) and Save stores exactly what is shown, after checking it is still what the
//! profile resolves to now (review S1). One grant per client and profile: a new one replaces the old (review M2).
//!
//! Keyboard: Tab and Shift+Tab move through the stops (filter, clients, profiles, lifetimes, ticks, addresses, Cancel,
//! Save); Space or Enter acts on the stop with the ring; Up and Down move in the profile list; Escape cancels. A bare
//! Enter never saves: Save must have the ring (review S6).

use super::agents_page::{class_colour, hex, small, warn};
use super::*;
use crate::text_input::{InputEvent, TextInput};
use gpui::{ScrollStrategy, Subscription, UniformListScrollHandle, uniform_list};
use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::grants::{AgentPin, Capability, Grant, HopPin, ProfilePin, Scope};
use myxterm_agent_policy::rules::rules;
use myxterm_agent_policy::text::sanitise_line;
use std::time::Duration;

/// The lifetimes offered (design 1.4), each only up to the class's maximum.
const LIFETIMES: [Duration; 4] = [
    Duration::from_secs(3600),
    Duration::from_secs(8 * 3600),
    Duration::from_secs(24 * 3600),
    Duration::from_secs(7 * 24 * 3600),
];

/// A saved session the sheet offers, read once when it opens (review M6).
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    id: String,
    name: String,
    /// The folder path, `a / b`: two sessions of one name are told apart (step-3d-2 recheck R-S4).
    folder: String,
    class: EnvClass,
}

/// A place the keyboard can be on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Filter,
    Client(usize),
    Profiles,
    Life(usize),
    Tick(usize),
    Addresses,
    Cancel,
    Save,
}

pub(crate) struct GrantDraft {
    clients: Vec<String>,
    client: Option<String>,
    candidates: Vec<Candidate>,
    /// There are Mosh sessions, which aren't in the list.
    has_mosh: bool,
    /// Indices into `candidates` that match the filter.
    shown: Vec<usize>,
    filter: Entity<TextInput>,
    _filter_sub: Subscription,
    list: UniformListScrollHandle,
    /// The row the keyboard is on in `shown`.
    row: usize,
    profile: Option<String>,
    /// The pin as resolved when the profile was picked, or why it can't be granted.
    pin: Option<Result<(ProfilePin, EnvClass), String>>,
    life: Option<Duration>,
    /// The human's "this saved password may be sent to port N" tick, one per hop in [`ProfilePin::hops`] order.
    port_ticks: Vec<bool>,
    show_addresses: bool,
    error: Option<String>,
    focus: FocusHandle,
    at: Stop,
}

impl GrantDraft {
    /// Why the picked profile can't be granted, if it can't.
    #[cfg(test)]
    pub(crate) fn pin_error(&self) -> Option<&str> {
        match &self.pin {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn ring_on_save(&self) -> bool {
        self.at == Stop::Save
    }

    #[cfg(test)]
    pub(crate) fn filter_text(&self, cx: &App) -> String {
        self.filter.read(cx).text()
    }

    #[cfg(test)]
    pub(crate) fn addresses(&self) -> bool {
        self.show_addresses
    }

    fn refilter(&mut self, cx: &App) {
        let q = self.filter.read(cx).text().to_lowercase();
        self.shown = self
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                q.is_empty()
                    || c.name.to_lowercase().contains(&q)
                    || c.folder.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect();
        self.row = 0;
    }

    fn lifetimes(&self) -> Vec<Duration> {
        match &self.pin {
            Some(Ok((_, class))) => {
                let max = rules(*class).max_lifetime;
                LIFETIMES.into_iter().filter(|l| *l <= max).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Hops whose saved password could be sent to a port other than 22: each needs its own tick.
    fn tickable(&self) -> Vec<usize> {
        match &self.pin {
            Some(Ok((pin, _))) => pin
                .hops()
                .enumerate()
                .filter(|(_, h)| needs_tick(h))
                .map(|(i, _)| i)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The stops in order, for what is on the sheet now.
    fn stops(&self) -> Vec<Stop> {
        let mut v = vec![Stop::Filter];
        v.extend((0..self.clients.len()).map(Stop::Client));
        if !self.shown.is_empty() {
            v.push(Stop::Profiles);
        }
        v.extend((0..self.lifetimes().len()).map(Stop::Life));
        v.extend(self.tickable().into_iter().map(Stop::Tick));
        if matches!(self.pin, Some(Ok(_))) {
            v.push(Stop::Addresses);
        }
        v.push(Stop::Cancel);
        v.push(Stop::Save);
        v
    }

    fn savable(&self) -> bool {
        self.client.is_some() && matches!(self.pin, Some(Ok(_))) && self.life.is_some()
    }
}

/// A hop whose saved password may go out only with the human's tick (step-3 review M5).
fn needs_tick(h: &HopPin) -> bool {
    h.credential.is_some() && h.methods.password && h.port != 22
}

/// The ticks onto the pin, both in [`ProfilePin::hops`] order (jumps first, target last). Port 22 needs no tick.
pub(crate) fn apply_port_ticks(pin: &mut ProfilePin, ticks: &[bool]) {
    let n = pin.jumps.len();
    for (i, h) in pin.jumps.iter_mut().enumerate() {
        h.password_to_port = ticks.get(i).copied().unwrap_or(false) && h.port != 22;
    }
    pin.target.password_to_port = ticks.get(n).copied().unwrap_or(false) && pin.target.port != 22;
}

/// The pin for a grant on `e`: the live profile with every hop's host key from this run's human connections (step-3
/// review M4), or why there is none.
pub(super) fn draft_pin(e: &Entry) -> Result<(ProfilePin, EnvClass), String> {
    let labels = myxterm_sessions::env_labels::installed();
    let state =
        myxterm_sessions::LabelState::of(&labels, myxterm_sessions::env_labels::failed_closed());
    let user = crate::connect::local_user();
    let live = crate::agents_profiles::live_profile(e, state, user.as_deref())
        .map_err(|why| sanitise_line(&why, 300))?;
    if !crate::agents_profiles::grantable(live.class) {
        return Err(tr!(
            "{class} profiles can't be granted to agents.",
            class = live.class.as_str()
        ));
    }
    let mut pin = live.pin;
    for h in std::iter::once(&mut pin.target).chain(pin.jumps.iter_mut()) {
        match myxterm_sshterm::seen_keys::get(&h.host, h.port) {
            Some(k) => h.host_key = k.to_openssh(),
            None => {
                return Err(tr!(
                    "No verified host key for {host}:{port} yet. Connect to this session once in a normal tab in this MyXterm run.",
                    host = sanitise_line(&h.host, 120),
                    port = h.port
                ));
            }
        }
    }
    Ok((pin, live.class))
}

fn life_label(d: Duration) -> String {
    let h = d.as_secs() / 3600;
    if h >= 24 {
        trn!(n = h / 24, one = "{n} day", other = "{n} days")
    } else {
        trn!(n = h, one = "{n} hour", other = "{n} hours")
    }
}

/// Everything the grant will pin, one line each (review M5). Shown in full: nothing is cut.
pub(super) fn pin_lines(pin: &ProfilePin, class: EnvClass) -> Vec<(String, bool)> {
    let mut v = Vec::new();
    let label = pin.label.tag.as_deref().unwrap_or("-");
    v.push((
        tr!(
            "Class {class} (label {label})",
            class = class.as_str(),
            label = sanitise_line(label, 80)
        ),
        false,
    ));
    let n = pin.jumps.len();
    for (i, h) in pin.hops().enumerate() {
        let role = if i == n {
            tr!(ctx = "agents grant", "target").to_string()
        } else {
            tr!("jump {i} of {n}", i = i + 1, n = n)
        };
        let fp = myxterm_ssh::HostKey::from_openssh(&h.host_key)
            .map(|k| k.fingerprint())
            .unwrap_or_default();
        v.push((
            format!(
                "{role}: {}  {fp}",
                sanitise_line(&format!("{}@{}:{}", h.user, h.host, h.port), 300)
            ),
            false,
        ));
        let mut how: Vec<String> = Vec::new();
        if h.methods.key_files {
            how.push(tr!("key files").to_string());
        }
        if h.methods.agent {
            how.push(match &pin.agent {
                AgentPin::Env => tr!("SSH agent from the environment").to_string(),
                AgentPin::Path(p) => tr!("SSH agent at {path}", path = sanitise_line(p, 300)),
                AgentPin::Disabled => tr!("SSH agent (off)").to_string(),
            });
        }
        if h.methods.password {
            how.push(tr!(ctx = "agents grant", "password").to_string());
        }
        if h.methods.keyboard_interactive {
            how.push(tr!("keyboard-interactive").to_string());
        }
        v.push((
            format!("    {}", tr!("signs in with: {how}", how = how.join(", "))),
            false,
        ));
        if let Some(cred) = &h.credential {
            v.push((
                format!(
                    "    {}",
                    tr!("saved credential {id}", id = sanitise_line(cred, 120))
                ),
                true,
            ));
        }
        // Recheck R-S3: the password tick is part of what is pinned (the Add grant sheet shows the tick itself).
        if h.password_to_port {
            v.push((
                format!(
                    "    {}",
                    tr!(
                        ctx = "agents review",
                        "password to port {port}",
                        port = h.port
                    )
                ),
                true,
            ));
        }
        if !h.identity_files.is_empty() {
            let files: Vec<String> = h
                .identity_files
                .iter()
                .map(|f| sanitise_line(f, 400))
                .collect();
            v.push((
                format!(
                    "    {}",
                    tr!("identity files: {files}", files = files.join(", "))
                ),
                false,
            ));
        }
        if !h.certificate_files.is_empty() {
            let files: Vec<String> = h
                .certificate_files
                .iter()
                .map(|f| sanitise_line(f, 400))
                .collect();
            v.push((
                format!(
                    "    {}",
                    tr!("certificate files: {files}", files = files.join(", "))
                ),
                false,
            ));
        }
        if h.default_identities {
            v.push((format!("    {}", tr!("and the default key files")), false));
        }
        let l = &h.legacy;
        let legacy: Vec<&str> = [
            (l.sha1_kex, "sha1_kex"),
            (l.group1_kex, "group1_kex"),
            (l.ssh_rsa_host_key, "ssh_rsa_host_key"),
            (l.cbc_ciphers, "cbc_ciphers"),
            (l.hmac_sha1, "hmac_sha1"),
            (l.rsa_sha1_user_sig, "rsa_sha1_user_sig"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| name)
        .collect();
        if !legacy.is_empty() {
            v.push((
                format!(
                    "    {}: {}",
                    tr!(ctx = "agents review", "legacy algorithms"),
                    legacy.join(", ")
                ),
                true,
            ));
        }
    }
    if let Some(p) = &pin.proxy {
        let mut t = format!(
            "{} {} {}:{}",
            tr!(ctx = "agents review", "proxy"),
            p.kind,
            p.host,
            p.port
        );
        if let Some(u) = &p.username {
            t.push_str(&format!(" ({u})"));
        }
        if let Some(cred) = &p.credential {
            t.push_str(&format!(" · {}", tr!("saved credential {id}", id = cred)));
        }
        v.push((sanitise_line(&t, 600), true));
    }
    if !pin.proxy_command.is_empty() {
        // In full (step-3 review M5): every argument, however long.
        v.push((
            format!(
                "ProxyCommand: {}", // l10n: not-ui ssh option name
                pin.proxy_command
                    .iter()
                    .map(|a| sanitise_line(a, 4096))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            true,
        ));
    }
    v
}

impl Workspace {
    pub(super) fn agents_open_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.agents_page_live() {
            return;
        }
        let Some(h) = self.agents.host.as_ref() else {
            return;
        };
        let clients: Vec<String> = h.clients.iter().map(|c| c.id.clone()).collect();
        let labels = myxterm_sessions::env_labels::installed();
        let state = myxterm_sessions::LabelState::of(
            &labels,
            myxterm_sessions::env_labels::failed_closed(),
        );
        let mut candidates: Vec<Candidate> = self
            .store
            .as_ref()
            .map(|s| {
                s.entries()
                    .iter()
                    .filter(|e| {
                        e.kind == Kind::Ssh && e.ssh.engine() == myxterm_sessions::Engine::Builtin
                    })
                    .map(|e| Candidate {
                        id: e.id.clone(),
                        name: sanitise_line(&e.name, 120),
                        folder: sanitise_line(&e.folder.join(" / "), 200),
                        class: myxterm_sessions::agent_class(e.environment.as_deref(), state),
                    })
                    .collect()
            })
            .unwrap_or_default();
        candidates.sort_by_key(|a| a.name.to_lowercase());
        let has_mosh =
            (self.store.as_ref()).is_some_and(|s| s.entries().iter().any(|e| e.kind == Kind::Mosh));
        let filter = cx.new(|cx| TextInput::new(tr!("Filter sessions"), "", cx).max_len(80));
        let sub = cx.subscribe(&filter, |ws, _, _: &InputEvent, cx| {
            if let Some(d) = ws.agents.page.draft.as_mut() {
                d.refilter(cx);
            }
            cx.notify();
        });
        let shown = (0..candidates.len()).collect();
        self.agents.page.draft = Some(GrantDraft {
            client: (clients.len() == 1).then(|| clients[0].clone()),
            clients,
            candidates,
            has_mosh,
            shown,
            filter,
            _filter_sub: sub,
            list: UniformListScrollHandle::new(),
            row: 0,
            profile: None,
            pin: None,
            life: None,
            port_ticks: Vec::new(),
            show_addresses: false,
            error: None,
            focus: cx.focus_handle(),
            at: Stop::Filter,
        });
        self.agents.page.draft_focus = true;
        let _ = window;
        cx.notify();
    }

    fn agents_close_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agents.page.draft = None;
        self.refocus_active(window, cx);
        cx.notify();
    }

    fn agents_pick_profile(&mut self, id: String, cx: &mut Context<Self>) {
        let pin = self.agents_entry(&id).map(draft_pin);
        let Some(d) = self.agents.page.draft.as_mut() else {
            return;
        };
        d.port_ticks = match &pin {
            Some(Ok((p, _))) => vec![false; p.hops().count()],
            _ => Vec::new(),
        };
        d.life = pin
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|(_, class)| rules(*class).default_lifetime);
        d.pin = pin.or_else(|| Some(Err(tr!("This session no longer exists.").to_string())));
        d.profile = Some(id);
        d.error = None;
        cx.notify();
    }

    /// The grants of the drafted client for the drafted profile: Save replaces them (review M2).
    fn agents_draft_replaces(&self) -> Vec<String> {
        let (Some(h), Some(d)) = (self.agents.host.as_ref(), self.agents.page.draft.as_ref())
        else {
            return Vec::new();
        };
        let (Some(client), Some(profile)) = (&d.client, &d.profile) else {
            return Vec::new();
        };
        h.service
            .grants()
            .list()
            .iter()
            .filter(|g| g.client == *client && g.profiles.iter().any(|p| p.profile_id == *profile))
            .map(|g| g.id.clone())
            .collect()
    }

    /// Save on the snapshot shown, if it is still what the profile resolves to (review S1); files first (review S2).
    fn agents_save_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.agents_page_live() {
            return;
        }
        let replaces = self.agents_draft_replaces();
        let now_pin = self
            .agents
            .page
            .draft
            .as_ref()
            .and_then(|d| d.profile.clone())
            .and_then(|id| self.agents_entry(&id).map(draft_pin));
        let (Some(h), Some(d)) = (self.agents.host.as_ref(), self.agents.page.draft.as_mut())
        else {
            return;
        };
        let (Some(client), Some(Ok((shown, _))), Some(life)) =
            (d.client.clone(), d.pin.clone(), d.life)
        else {
            return;
        };
        if !matches!(&now_pin, Some(Ok((p, _))) if *p == shown) {
            d.port_ticks = match &now_pin {
                Some(Ok((p, _))) => vec![false; p.hops().count()],
                _ => Vec::new(),
            };
            d.pin =
                now_pin.or_else(|| Some(Err(tr!("This session no longer exists.").to_string())));
            d.error =
                Some(tr!("The session changed while this was open. Check it again.").to_string());
            cx.notify();
            return;
        }
        let mut pin = shown;
        // Fable 3d-2 Q8: notes holding a secret released in this run, or a private key, are refused at Save.
        if !pin.notes.is_empty() && h.service.holds_known_secret(&pin.notes) {
            d.error = Some(
                tr!("The notes for agents hold a secret or a private key. Remove it from the session and try again.")
                    .to_string(),
            );
            cx.notify();
            return;
        }
        apply_port_ticks(&mut pin, &d.port_ticks);
        let Ok(n) = myxterm_mcp::handshake::nonce() else {
            d.error = Some(tr!("No grant id could be made. Try again.").to_string());
            cx.notify();
            return;
        };
        let now = jiff::Timestamp::now();
        let grant = Grant {
            id: format!("g-{}", hex(&n[..8])),
            client,
            created: now.to_string(),
            expires: (now
                + jiff::SignedDuration::try_from(life).unwrap_or(jiff::SignedDuration::ZERO))
            .to_string(),
            scope: Scope::Profile,
            capabilities: vec![Capability::Exec],
            show_addresses: d.show_addresses,
            max_output_bytes: None,
            timeout_s: None,
            profiles: vec![pin],
        };
        let mut all = h.service.grants();
        for r in &replaces {
            all.remove(r);
        }
        if let Err(e) = grant.validate().and_then(|()| all.add(grant.clone())) {
            d.error = Some(tr!(
                "This grant breaks a rule and was not saved: {why}",
                why = sanitise_line(&e.to_string(), 300)
            ));
            cx.notify();
            return;
        }
        if let Err(e) = Self::agents_write(&all, &h.clients) {
            d.error = Some(tr!(
                "The agents files could not be saved, so nothing was changed: {e}",
                e = sanitise_line(&e, 300)
            ));
            cx.notify();
            return;
        }
        if let Err(e) = h.service.add_grant(grant, &replaces) {
            d.error = Some(tr!(
                "This grant breaks a rule and was not saved: {why}",
                why = sanitise_line(&e.to_string(), 300)
            ));
            cx.notify();
            return;
        }
        self.agents.page.error = None;
        self.agents.page.grants = None;
        self.agents_sync_profiles(cx);
        self.agents_close_draft(window, cx);
    }

    /// Space or Enter on the stop with the ring.
    fn agents_draft_act(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.agents.page.draft.as_mut() else {
            return;
        };
        match d.at {
            Stop::Filter => {}
            Stop::Client(i) => d.client = d.clients.get(i).cloned(),
            Stop::Profiles => {
                if let Some(c) = d.shown.get(d.row).and_then(|i| d.candidates.get(*i))
                    && crate::agents_profiles::grantable(c.class)
                {
                    let id = c.id.clone();
                    self.agents_pick_profile(id, cx);
                }
            }
            Stop::Life(i) => d.life = d.lifetimes().get(i).copied(),
            Stop::Tick(i) => {
                if let Some(t) = d.port_ticks.get_mut(i) {
                    *t = !*t;
                }
            }
            Stop::Addresses => d.show_addresses = !d.show_addresses,
            Stop::Cancel => return self.agents_close_draft(window, cx),
            Stop::Save => return self.agents_save_draft(window, cx),
        }
        cx.notify();
    }

    /// A click in the sheet moves the keyboard there too: the ring and the key handling never stay on a stop the
    /// human left with the mouse (step-3d-2 recheck R1).
    fn agents_draft_clicked(&mut self, at: Stop, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.agents.page.draft.as_mut() {
            d.at = at;
            window.focus(&d.focus, cx);
        }
    }

    fn agents_draft_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.agents.page.draft.as_mut() else {
            return;
        };
        // The filter has the keyboard whenever it has focus, however it got it (a click): Space and Enter typed
        // there never act on another stop (recheck R1).
        if d.filter.focus_handle(cx).is_focused(window) {
            d.at = Stop::Filter;
        }
        let k = &ev.keystroke;
        match k.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                return self.agents_close_draft(window, cx);
            }
            "tab" => {
                let stops = d.stops();
                let i = stops.iter().position(|s| *s == d.at).unwrap_or(0);
                let n = stops.len();
                d.at = stops[if k.modifiers.shift {
                    (i + n - 1) % n
                } else {
                    (i + 1) % n
                }];
                if d.at == Stop::Filter {
                    window.focus(&d.filter.focus_handle(cx), cx);
                } else {
                    window.focus(&d.focus, cx);
                }
            }
            // The filter field takes everything else.
            _ if d.at == Stop::Filter => return,
            "up" | "down" if d.at == Stop::Profiles && !d.shown.is_empty() => {
                d.row = if k.key == "up" {
                    d.row.saturating_sub(1)
                } else {
                    (d.row + 1).min(d.shown.len() - 1)
                };
                d.list.scroll_to_item(d.row, ScrollStrategy::Nearest);
            }
            "space" | "enter" => {
                cx.stop_propagation();
                return self.agents_draft_act(window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn agents_draft_rows(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some(d) = self.agents.page.draft.as_ref() else {
            return Vec::new();
        };
        let ring = d.at == Stop::Profiles;
        range
            .filter_map(|r| {
                let cand = d.candidates.get(*d.shown.get(r)?)?;
                let ok = crate::agents_profiles::grantable(cand.class);
                let on = d.profile.as_deref() == Some(cand.id.as_str());
                let id = cand.id.clone();
                let sel = format!("agents-draft-profile-{id}");
                let mut item = div()
                    .id(gpui::SharedString::from(sel.clone()))
                    .debug_selector(move || sel.clone())
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .gap_2()
                    .items_center()
                    .rounded(px(size::R_SM))
                    .when(on, |e| e.bg(c(color::SELECTED)))
                    .when(ring && r == d.row, |e| e.shadow(theme::focus_ring_inside()))
                    .child(plate(
                        cand.class.as_str().into(),
                        class_colour(Some(cand.class)),
                        true,
                    ))
                    .child(cand.name.clone())
                    .when(!cand.folder.is_empty(), |e| {
                        e.child(small(cand.folder.clone()))
                    });
                if ok {
                    item = item
                        .cursor_pointer()
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.agents_draft_clicked(Stop::Profiles, window, cx);
                            if let Some(d) = ws.agents.page.draft.as_mut() {
                                d.row = r;
                            }
                            ws.agents_pick_profile(id.clone(), cx)
                        }));
                } else {
                    item = item
                        .opacity(0.5)
                        .child(small(tr!("PROD profiles are never granted")));
                }
                Some(item.into_any_element())
            })
            .collect()
    }

    /// The Add grant sheet, drawn through the overlay list on the AI agents page only.
    pub(super) fn agents_grant_box(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !matches!(
            self.tabs.get(self.active_of(MAIN_STRIP)),
            Some(Tab::AgentsPage)
        ) {
            return None;
        }
        let replaces = self.agents_draft_replaces();
        let d = self.agents.page.draft.as_ref()?;
        if std::mem::take(&mut self.agents.page.draft_focus) {
            if d.at == Stop::Filter {
                window.focus(&d.filter.focus_handle(cx), cx);
            } else {
                window.focus(&d.focus, cx);
            }
        }
        let ring = |mut e: gpui::Stateful<gpui::Div>, on: bool| {
            let ring = theme::focus_ring_for(&mut e);
            if on { e.shadow(ring) } else { e }
        };
        let choice = |id: String, label: String, on: bool, at: bool| {
            ring(
                div()
                    .id(gpui::SharedString::from(id.clone()))
                    .debug_selector(move || id.clone())
                    .px_2()
                    .py_1()
                    .rounded(px(size::R_SM))
                    .border_1()
                    .border_color(c(if on { color::ACCENT } else { color::BORDER }))
                    .when(on, |d| d.bg(c(color::SELECTED)))
                    .cursor_pointer()
                    .child(label),
                at,
            )
        };
        let mut body = div().flex().flex_col().gap_2();
        // Client.
        body = body.child(small(tr!("Client")));
        if d.clients.is_empty() {
            body = body.child(warn(tr!(
                "Add a client first: there is no one to grant to."
            )));
        }
        let mut row = div().flex().flex_wrap().gap_2();
        for (i, id) in d.clients.iter().enumerate() {
            let pick = id.clone();
            row = row.child(
                choice(
                    format!("agents-draft-client-{id}"),
                    id.clone(),
                    d.client.as_deref() == Some(id.as_str()),
                    d.at == Stop::Client(i),
                )
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.agents_draft_clicked(Stop::Client(i), window, cx);
                    if let Some(d) = ws.agents.page.draft.as_mut() {
                        d.client = Some(pick.clone());
                    }
                    cx.notify();
                })),
            );
        }
        body = body.child(row);
        // Profile: built-in SSH sessions, filtered, virtualised (review M6); PROD ones say why not.
        body = body.child(small(tr!("Profile")));
        body = body.child(
            div()
                .debug_selector(|| "agents-draft-filter".into())
                .when(d.at == Stop::Filter, |e| e.shadow(theme::focus_ring()))
                .rounded(px(size::R_SM))
                .child(d.filter.clone()),
        );
        if d.has_mosh {
            body = body.child(small(crate::agents_profiles::no_mosh()));
        }
        if d.candidates.is_empty() {
            body = body.child(warn(tr!("No saved session uses the built-in SSH engine.")));
        } else if d.shown.is_empty() {
            body = body.child(small(tr!("No session matches.")));
        } else {
            body = body.child(crate::page_scroll::tracked_rows(
                "agents-draft-profiles-bar",
                div().w_full().flex_none().flex().flex_col(),
                &d.list,
                uniform_list(
                    "agents-draft-profiles",
                    d.shown.len(),
                    cx.processor(|ws, range: std::ops::Range<usize>, _, cx| {
                        ws.agents_draft_rows(range, cx)
                    }),
                )
                .track_scroll(&d.list)
                .h(px(168.0)),
            ));
        }
        let ticks = d.tickable();
        match &d.pin {
            None => {}
            Some(Err(why)) => {
                body = body.child(warn(sanitise_line(why, 400)));
            }
            Some(Ok((pin, class))) => {
                // Lifetime, up to the class maximum.
                body = body.child(small(tr!("Expires after")));
                let mut lives = div().flex().gap_2();
                for (i, l) in d.lifetimes().into_iter().enumerate() {
                    lives = lives.child(
                        choice(
                            format!("agents-draft-life-{}", l.as_secs()),
                            life_label(l),
                            d.life == Some(l),
                            d.at == Stop::Life(i),
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.agents_draft_clicked(Stop::Life(i), window, cx);
                            if let Some(d) = ws.agents.page.draft.as_mut() {
                                d.life = Some(l);
                            }
                            cx.notify();
                        })),
                    );
                }
                body = body.child(lives);
                // Everything that will be pinned.
                body = body.child(small(tr!("What will be pinned")));
                let mut lines = div()
                    .debug_selector(|| "agents-draft-pin".into())
                    .pl_3()
                    .flex()
                    .flex_col()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::UI_SECONDARY));
                for (t, w) in pin_lines(pin, *class) {
                    lines = lines.child(
                        div()
                            .text_color(c(if w { color::WARN } else { color::TEXT }))
                            .child(t),
                    );
                }
                body = body.child(lines);
                // Fable 3d-2 Q8: the notes the agent will get are shown in full before Save.
                if !pin.notes.is_empty() {
                    body = body.child(small(tr!(
                        "Notes for agents, sent with this grant (edit them in the session):"
                    )));
                    body = body.child(
                        div()
                            .debug_selector(|| "agents-draft-notes".into())
                            .pl_3()
                            .flex()
                            .flex_col()
                            .text_size(px(size::UI_SECONDARY))
                            .children(pin.notes.lines().map(|l| div().child(l.to_string()))),
                    );
                }
                let hops: Vec<&HopPin> = pin.hops().collect();
                for i in &ticks {
                    let i = *i;
                    let Some(hop) = hops.get(i) else {
                        continue;
                    };
                    let ticked = d.port_ticks.get(i).copied().unwrap_or(false);
                    body = body.child(
                        choice(
                            format!("agents-draft-port-{i}"),
                            tr!(
                                "The saved password of {hop} may be sent to port {port}",
                                hop = sanitise_line(&format!("{}@{}", hop.user, hop.host), 200),
                                port = hop.port
                            ),
                            ticked,
                            d.at == Stop::Tick(i),
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.agents_draft_clicked(Stop::Tick(i), window, cx);
                            if let Some(t) = ws
                                .agents
                                .page
                                .draft
                                .as_mut()
                                .and_then(|d| d.port_ticks.get_mut(i))
                            {
                                *t = !*t;
                            }
                            cx.notify();
                        })),
                    );
                    if !ticked {
                        // Review S8: what unticked means.
                        body = body.child(small(tr!(
                            "Without this, agents can sign in to this host with keys only."
                        )));
                    }
                }
                body = body.child(
                    choice(
                        "agents-draft-addresses".into(),
                        tr!("Show host addresses to the agent").to_string(),
                        d.show_addresses,
                        d.at == Stop::Addresses,
                    )
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.agents_draft_clicked(Stop::Addresses, window, cx);
                        if let Some(d) = ws.agents.page.draft.as_mut() {
                            d.show_addresses = !d.show_addresses;
                        }
                        cx.notify();
                    })),
                );
                if !replaces.is_empty() {
                    body = body.child(warn(tr!(
                        "This replaces the grant this client already has for this profile."
                    )));
                }
            }
        }
        if let Some(e) = &d.error {
            body = body.child(
                div()
                    .debug_selector(|| "agents-draft-error".into())
                    .text_color(c(color::ERROR))
                    .child(sanitise_line(e, 600)),
            );
        }
        let savable = d.savable();
        let save = ring(
            Workspace::button_kind(
                "agents-draft-save",
                "check",
                tr!(button, ctx = "agents page", "Save grant"),
                ButtonKind::Primary,
            )
            .debug_selector(|| "agents-draft-save".into()),
            d.at == Stop::Save,
        )
        .when(!savable, |b| b.opacity(0.45).cursor_default())
        .when(savable, |b| {
            b.on_click(cx.listener(|ws, _, window, cx| {
                ws.agents_draft_clicked(Stop::Save, window, cx);
                ws.agents_save_draft(window, cx)
            }))
        });
        let cancel = ring(
            Workspace::button_kind(
                "agents-draft-cancel",
                "",
                tr!(button, ctx = "agents page", "Cancel"),
                ButtonKind::Secondary,
            ),
            d.at == Stop::Cancel,
        )
        .on_click(cx.listener(|ws, _, window, cx| ws.agents_close_draft(window, cx)));
        let focus = d.focus.clone();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::scrim())
                .occlude()
                .child(
                    div()
                        .id("agents-draft")
                        .debug_selector(|| "agents-draft".into())
                        .track_focus(&focus)
                        .key_context(crate::keybinds::CARD_KEYS)
                        .role(gpui::Role::Dialog)
                        .aria_label(tr!("Add a grant"))
                        // Captured, so Tab and Escape work from the filter field too.
                        .capture_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                            ws.agents_draft_key(ev, window, cx)
                        }))
                        .w(px(680.0))
                        .max_w(gpui::relative(0.92))
                        .max_h(gpui::relative(0.85))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_5()
                        .rounded(px(size::R_LG))
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .shadow(theme::elevation(3))
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!("Add a grant")),
                        )
                        .child(crate::page_scroll::block(
                            "agents-draft-body-bar",
                            div().flex_1().min_h_0().flex().flex_col(),
                            div()
                                .id("agents-draft-body")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(body),
                        ))
                        .child(div().flex().gap_2().justify_end().child(cancel).child(save)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_agent_policy::grants::{LabelPin, LegacyPin, MethodsPin};

    fn hop(host: &str, port: u16, cred: bool) -> HopPin {
        HopPin {
            host: host.into(),
            port,
            user: "ops".into(),
            credential: cred.then(|| "cred-1".into()),
            identity_files: vec![],
            certificate_files: vec![],
            default_identities: false,
            identity_fingerprints: vec![],
            methods: MethodsPin {
                password: true,
                ..MethodsPin::default()
            },
            legacy: LegacyPin::default(),
            host_key: "ssh-ed25519 AAAA".into(),
            password_to_port: false,
        }
    }

    /// Step-3d-2 review M1: the sheet lists hops jumps first, target last; a tick lands on the hop it was drawn for.
    /// The editor's field takes no more than a grant holds.
    #[test]
    fn the_editor_bounds_agent_notes_as_the_grant_does() {
        assert_eq!(
            crate::session_editor::AGENT_NOTES_MAX,
            myxterm_agent_policy::grants::MAX_AGENT_NOTES
        );
    }

    #[test]
    fn a_port_tick_lands_on_the_hop_it_was_shown_for() {
        let mut pin = ProfilePin {
            profile_id: "p1".into(),
            name: "lab".into(),
            class: "LAB".into(),
            label: LabelPin {
                tag: Some("lab".into()),
                production_like: false,
                lab_class: true,
            },
            engine: "builtin".into(),
            target: hop("web.lab.example", 2222, true),
            jumps: vec![hop("jump.lab.example", 2200, true)],
            proxy: None,
            proxy_command: vec![],
            agent: AgentPin::Disabled,
            notes: String::new(),
        };
        let shown: Vec<&str> = pin.hops().map(|h| h.host.as_str()).collect();
        assert_eq!(shown, ["jump.lab.example", "web.lab.example"]);
        apply_port_ticks(&mut pin, &[false, true]);
        assert!(pin.target.password_to_port, "the target was ticked");
        assert!(!pin.jumps[0].password_to_port, "the jump was not");
        apply_port_ticks(&mut pin, &[true, false]);
        assert!(pin.jumps[0].password_to_port && !pin.target.password_to_port);
        // Port 22 needs no tick, and a tick never marks it.
        pin.target.port = 22;
        apply_port_ticks(&mut pin, &[false, true]);
        assert!(!pin.target.password_to_port);
    }
}
