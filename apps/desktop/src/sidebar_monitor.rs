//! The Monitor half of the panel under the session tree (MON-001): CPU, memory, network, disks and processes of the
//! host whose terminal is in front, read by `monitor` over that tab's own connection.
//!
//! Which host may be asked is decided here. The one in front is asked by itself (owner, 2026-12-26), unless its session
//! says no, Stop was pressed for it, Settings leaves PROD hosts alone, or it turned out not to be a Linux host. Figures
//! belong to a connection, never to the panel: with another tab in front, the ones drawn are that tab's own or none.
//! Tabs that share one connection share its monitor.

use super::sidebar_history::Side;
use super::status_monitor::{MonitorBar, Offer};
use super::*;
use crate::monitor::{Hangs, Look, Monitor, Phase, Shot, Stopped};
use gpui::{ScrollHandle, canvas, fill, size as gpui_size};
use myxterm_files::Channels;
use myxterm_l10n::{tr, trn};
use myxterm_monitor::cards::Card;
use myxterm_monitor::{Point, Processes};
use myxterm_sshterm::EngineLink;
use std::sync::Arc;

/// The id of "Monitor PROD hosts" in Settings.
pub(super) const SETTING: &str = "monitor_prod";
/// Remembered hosts; the oldest goes first.
const REMEMBERED: usize = 500;
/// Connections whose last figures are kept while their tab is not in front.
const KEPT: usize = 8;

/// The connection a pane sits on.
/// An open tab's connection for the board of hosts.
pub(super) struct Lent {
    pub link: Arc<dyn Channels>,
    /// Its mark for a `df` that hangs.
    pub hangs: Arc<Hangs>,
    /// "ops@web-1 via bastion": whose connection it is.
    pub host: String,
}

/// The account that a session signs in as, as a connection for it would find it out. `None`: its saved login wasn't
/// read yet.
fn signs_in_as(e: &Entry) -> Option<String> {
    let of_login = |id: &String| crate::vault_io::cached(id).map(|c| c.username);
    let user = match (&e.user, crate::place::signs(e).credential) {
        (Some(u), _) => Some(u.trim().to_owned()),
        (None, Some(id)) => of_login(&id)?,
        (None, None) => None,
    };
    user.or_else(crate::connect::local_user)
}

/// Whether a tab's target is reached as the session's is now: the same jump hosts, proxy and engine.
fn same_way(tab: &SshTarget, now: &SshTarget) -> bool {
    use crate::place::Via;
    tab.jump == now.jump
        && Via::of(&tab.options) == Via::of(&now.options)
        && tab.options.engine() == now.options.engine()
}

#[derive(Clone)]
enum Seat {
    Engine(EngineLink),
    #[cfg(test)]
    Fake(gpui::EntityId, Arc<crate::monitor::tests::Host>),
}

impl Seat {
    fn same(&self, other: &Seat) -> bool {
        match (self, other) {
            (Seat::Engine(a), Seat::Engine(b)) => a.same(b),
            #[cfg(test)]
            (Seat::Fake(a, h), Seat::Fake(b, o)) => a == b && Arc::ptr_eq(h, o),
            #[cfg(test)]
            _ => false,
        }
    }

    /// The same tab, or another one on the same connection.
    fn same_connection(&self, other: &Seat) -> bool {
        match (self, other) {
            (Seat::Engine(a), Seat::Engine(b)) => a.same_connection(b),
            #[cfg(test)]
            (Seat::Fake(_, h), Seat::Fake(_, o)) => Arc::ptr_eq(h, o),
            #[cfg(test)]
            _ => false,
        }
    }

    fn channels(&self) -> Arc<dyn Channels> {
        match self {
            Seat::Engine(l) => Arc::new(l.clone()),
            #[cfg(test)]
            Seat::Fake(_, h) => Arc::new(crate::monitor::tests::Link(h.clone())),
        }
    }
}

pub(super) struct MonitorPanel {
    watched: Vec<Watched>,
    /// What the panel and the status bar are about in the draw that is going on.
    front: Option<Front>,
    /// Its part of the status bar.
    pub bar: Entity<MonitorBar>,
    /// Live connections, and whether a `df` hangs on their host: Stop and Start don't make it forgotten.
    hangs: Vec<(Seat, Arc<Hangs>)>,
    /// Connections without a saved session for which Stop was pressed.
    stopped: Vec<Seat>,
    processes: bool,
    scroll: ScrollHandle,
    /// Tests: made-up hosts behind panes.
    #[cfg(test)]
    fakes: Vec<(gpui::EntityId, Arc<crate::monitor::tests::Host>)>,
}

struct Watched {
    link: Seat,
    monitor: Entity<Monitor>,
    look: Look,
    /// Why it won't go on by itself.
    stopped: Option<String>,
    _sub: gpui::Subscription,
}

impl MonitorPanel {
    pub fn new(cx: &mut Context<Workspace>) -> MonitorPanel {
        let hub = cx.weak_entity();
        MonitorPanel {
            bar: cx.new(|_| MonitorBar::new(hub)),
            watched: Vec::new(),
            front: None,
            hangs: Vec::new(),
            stopped: Vec::new(),
            processes: false,
            scroll: ScrollHandle::new(),
            #[cfg(test)]
            fakes: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn scroll_down(&self) {
        self.scroll.scroll_to_bottom();
    }

    #[cfg(test)]
    pub fn set_processes(&mut self, open: bool) {
        self.processes = open;
    }
}

/// The host in front.
#[derive(Clone)]
struct Host {
    link: Seat,
    pane: gpui::EntityId,
    /// The tab is in a container of it.
    container: bool,
    label: String,
    prod: bool,
    /// The saved session. `None`: an unsaved connection.
    session: Option<String>,
    /// That session and its address, to remember that this isn't a Linux host. `None` also for a tab that was opened
    /// before its session got another address.
    key: Option<String>,
    /// The session says no.
    off: bool,
}

/// Why a host that could be asked isn't.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Quiet {
    /// Settings leaves PROD hosts alone.
    Prod,
    /// The session says no.
    Session,
    /// Stop was pressed for this connection.
    Here,
    /// It didn't answer as a Linux host does.
    NotLinux,
}

impl Quiet {
    fn why(self) -> &'static str {
        match self {
            Quiet::Prod => tr!(
                safety,
                "Watching PROD hosts is turned off (Settings > Security)."
            ),
            Quiet::Session => tr!("Turned off for this session. Start turns it on again."),
            Quiet::Here => tr!("Stopped for this connection."),
            Quiet::NotLinux => {
                tr!("This host didn't answer like a Linux host, so it isn't asked by itself.")
            }
        }
    }
}

/// What the panel is about: a host, or the tab's name and why there is nothing to ask.
enum Front {
    Host(Host),
    None(String, bool, &'static str),
}

/// Whether PROD hosts may be asked at all; a policy lock says no.
pub(super) fn prod_allowed(setting: bool, locked: bool) -> bool {
    setting && !locked
}

impl Workspace {
    fn monitor_front(&self, cx: &App) -> Front {
        let nothing = |why| Front::None(String::new(), false, why);
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(0)) else {
            return nothing(tr!("Switch to an SSH tab to see how its host is doing."));
        };
        let pane = t.pane();
        let v = pane.view.read(cx);
        let session = pane.session.as_deref();
        let prod = v.link().prod() || self.session_is_prod(session);
        // The identity strip's own text, and nothing that the host says about itself.
        let Identity::Ssh(target) = v.identity() else {
            return nothing(tr!(
                "Only hosts that a tab reaches over SSH can be watched."
            ));
        };
        // The figures are the host's, whatever container the tab is in.
        let label = match &target.container {
            Some(_) => tr!("{host}, not the container", host = target.label()),
            None => target.label(),
        };
        let none = |why| Front::None(label.clone(), prod, why);
        let Some(link) = self.monitor_seat(pane) else {
            return none(tr!(
                "Needs MyXterm's own SSH engine; this tab uses the system's ssh (Edit session > Advanced SSH)."
            ));
        };
        if v.link().is_down() || v.exited() {
            return none(tr!("The connection has ended."));
        }
        let channels = link.channels();
        if !channels.is_ready() {
            return none(tr!("Waiting for the sign-in."));
        }
        if !crate::monitor::may_ask(channels.server_software().as_deref()) {
            return none(tr!(
                "Not supported: only Linux hosts with OpenSSH or Dropbear can be watched. Nothing was sent."
            ));
        }
        let entry = session.and_then(|id| self.entry_by_id(id));
        let off = entry.is_some_and(|e| e.ssh.no_monitor);
        let id = entry.map(|e| e.id.clone());
        let entry = entry
            // A tab that was opened before its session got another address isn't that session's host.
            .filter(|e| e.host.eq_ignore_ascii_case(&target.host));
        let key = entry.map(|e| host_key(e, target.port));
        Front::Host(Host {
            link,
            pane: pane.view.entity_id(),
            container: target.container.is_some(),
            label,
            prod,
            session: id,
            key,
            off,
        })
    }

    fn monitor_seat(&self, pane: &Pane) -> Option<Seat> {
        #[cfg(test)]
        if let Some((id, h)) =
            (self.monitor.fakes.iter()).find(|(id, _)| *id == pane.view.entity_id())
        {
            return Some(Seat::Fake(*id, h.clone()));
        }
        pane.link.clone().map(Seat::Engine)
    }

    fn monitor_shown(&self) -> bool {
        self.history.on && self.sidebar_open && self.history.side == Side::Monitor
    }

    /// The connection's monitor, whoever started it.
    fn monitor_on(&self, link: &Seat) -> Option<&Watched> {
        (self.monitor.watched.iter()).find(|w| w.link.same_connection(link))
    }

    /// The monitor that may be shown for `host`.
    fn monitor_of(&self, host: &Host) -> Option<&Watched> {
        (self.monitor_quiet(host).is_none())
            .then(|| self.monitor_on(&host.link))
            .flatten()
    }

    fn monitor_quiet(&self, host: &Host) -> Option<Quiet> {
        let here = |s: &Seat| s.same_connection(&host.link);
        let not_linux = |k: &String| self.monitor_not.contains(k);
        if host.prod && !self.monitor_prod_allowed() {
            Some(Quiet::Prod)
        } else if host.off {
            Some(Quiet::Session)
        } else if self.monitor.stopped.iter().any(here) {
            Some(Quiet::Here)
        } else if host.key.as_ref().is_some_and(not_linux) && self.monitor_on(&host.link).is_none()
        {
            // While this connection's monitor is there, it says more than this.
            Some(Quiet::NotLinux)
        } else {
            None
        }
    }

    fn monitor_prod_allowed(&self) -> bool {
        let locked = settings_page::Policy::current().lock_of(SETTING).is_some();
        prod_allowed(self.monitor_prod, locked)
    }

    /// The signed-in connection of an open tab of this session, for the board of hosts. None that leads somewhere else
    /// than the session does now, goes another way there, or is another account's.
    pub(super) fn monitor_link(&mut self, session: &Entry, cx: &App) -> Option<Lent> {
        let now = crate::connect::checked(session).ok()?;
        let account = signs_in_as(session)?;
        let panes = self.tabs.iter().filter_map(|t| match t {
            Tab::Terminal(t) => Some(t.panes.iter()),
            _ => None,
        });
        let (seat, host) = panes.flatten().find_map(|p| {
            if p.session.as_deref() != Some(session.id.as_str()) {
                return None;
            }
            let v = p.view.read(cx);
            let Identity::Ssh(target) = v.identity() else {
                return None;
            };
            if !same_way(target, &now) {
                return None;
            }
            let seat = self.monitor_seat(p)?;
            // Of the connection itself, not of what the tab was opened with.
            let (user, host, port) = match &seat {
                Seat::Engine(link) => link.signed_in_as()?,
                #[cfg(test)]
                Seat::Fake(..) => (
                    target.user.clone()?,
                    target.host.clone(),
                    target.port.unwrap_or(22),
                ),
            };
            let same = user == account
                && host.eq_ignore_ascii_case(&now.host)
                && port == now.port.unwrap_or(22);
            let link = seat.channels();
            let up = same && !v.link().is_down() && !v.exited() && link.is_ready();
            if !up || !crate::monitor::may_ask(link.server_software().as_deref()) {
                return None;
            }
            let there = SshTarget {
                user: Some(user),
                ..target.clone()
            };
            Some((seat, processes_view::host_words(&there)))
        })?;
        let hangs = self.hangs(&seat);
        Some(Lent {
            link: seat.channels(),
            hangs,
            host,
        })
    }

    /// Why the board of hosts doesn't ask this session's host.
    pub(super) fn board_quiet(&self, e: &Entry) -> Option<&'static str> {
        if e.kind != Kind::Ssh {
            return Some(tr!(
                "Only hosts that a tab reaches over SSH can be watched."
            ));
        }
        if e.ssh.no_monitor {
            return Some(tr!(
                "Turned off for this session (Edit session > Advanced SSH)."
            ));
        }
        if self.session_is_prod(Some(&e.id)) && !self.monitor_prod_allowed() {
            return Some(Quiet::Prod.why());
        }
        (self.monitor_not.contains(&session_key(e))).then(|| Quiet::NotLinux.why())
    }

    /// The board found out that this isn't a Linux host, or (`false`) somebody wants it to be asked again.
    pub(super) fn board_not_linux(&mut self, e: &Entry, not: bool) {
        let key = session_key(e);
        if not {
            self.remember_not_linux(&key);
        } else if self.monitor_not.contains(&key) {
            self.monitor_not.retain(|k| *k != key);
            self.save_settings();
        }
    }

    /// Called by each draw of the main window: starts the monitor of the host in front, ends what is no longer
    /// allowed, tells the figures on screen that somebody sees them, and the status bar what it may show.
    pub(super) fn sync_monitor(&mut self, window: &Window, cx: &mut Context<Self>) {
        let live = |s: &Seat| s.channels().is_ready();
        self.monitor.watched.retain(|w| live(&w.link));
        self.monitor.hangs.retain(|(s, _)| live(s));
        self.monitor.stopped.retain(live);
        let front = self.monitor_front(cx);
        let host = match &front {
            Front::Host(h) => Some(h.clone()),
            Front::None(..) => None,
        };
        self.monitor.front = Some(front);
        // Minimized or covered, there is nobody to ask for.
        let visible = window.is_visible();
        let looks = |h: &Host| visible && (self.monitor_shown() || self.monitor_in_bar(h));
        self.ask_monitor(host.filter(looks), cx);
        let offer = self.monitor_offer(visible);
        self.monitor.bar.update(cx, |b, _| b.offer(offer));
    }

    /// Whether the status bar shows the figures of `host`, once there are any. In a container's tab it doesn't: they
    /// are the host's, and beside the container's name they would be read as its own.
    fn monitor_in_bar(&self, host: &Host) -> bool {
        self.monitor_bar && !host.container
    }

    /// What the status bar has for the host in front (TAB_LOOK_R1 W5).
    fn monitor_offer(&self, visible: bool) -> Offer {
        let quiet = |why: &str| Offer {
            tip: Some(why.to_owned().into()),
            ..Offer::default()
        };
        let host = match &self.monitor.front {
            Some(Front::Host(h)) => h,
            Some(Front::None(_, _, why)) => return quiet(why),
            None => return Offer::default(),
        };
        let ready = |tip: Option<&'static str>| Offer {
            tip: tip.map(Into::into),
            ready: true,
            ..Offer::default()
        };
        match self.monitor_of(host) {
            None => match self.monitor_quiet(host) {
                Some(Quiet::Prod) => quiet(Quiet::Prod.why()),
                why => ready(why.map(Quiet::why)),
            },
            Some(Watched {
                stopped: Some(why), ..
            }) => quiet(why),
            Some(w) if self.monitor_in_bar(host) => Offer {
                figures: true,
                at: visible.then(|| (host.pane, w.monitor.entity_id())),
                ..ready(None)
            },
            Some(_) if self.monitor_bar => ready(Some(tr!(
                "The figures are the host's, not the container's, so they are only in the panel."
            ))),
            Some(_) => ready(None),
        }
    }

    /// The window was minimized or covered: no draw will say that nobody looks.
    pub(super) fn hide_monitor(&mut self, cx: &mut Context<Self>) {
        for w in &self.monitor.watched {
            w.look.unseen();
        }
        self.monitor.bar.update(cx, |b, _| b.hide());
    }

    /// `host` is the one whose figures are on screen, if any.
    fn ask_monitor(&mut self, host: Option<Host>, cx: &mut Context<Self>) {
        for w in &self.monitor.watched {
            let shown = |h: &Host| h.link.same_connection(&w.link);
            if !host.as_ref().is_some_and(shown) {
                w.look.unseen();
            }
        }
        let Some(host) = host else {
            return;
        };
        if self.monitor_quiet(&host).is_some() {
            (self.monitor.watched).retain(|w| !w.link.same_connection(&host.link));
            return;
        }
        if let Some(w) = self.monitor_of(&host) {
            w.look.want_processes(self.monitor_lists_processes());
            w.look.seen();
            return;
        }
        self.watch_host(host, cx);
    }

    /// Only the panel shows them.
    fn monitor_lists_processes(&self) -> bool {
        self.monitor.processes && self.monitor_shown()
    }

    /// `m` has an answer, or its state changed. Only the panel is drawn for each; the status bar draws itself.
    fn monitor_news(&mut self, m: &Entity<Monitor>, key: Option<&str>, cx: &mut Context<Self>) {
        let (stopped, answer) = {
            let m = m.read(cx);
            let stopped = match &m.phase {
                Phase::Stopped(s) => Some((s.for_good(), why_stopped(s))),
                _ => None,
            };
            (stopped, m.answer())
        };
        // What isn't a Linux host isn't asked again at each connect.
        if let (Some((true, _)), Some(k)) = (&stopped, key) {
            self.remember_not_linux(k);
        }
        let shown = self.monitor_shown();
        let Some(w) = self.monitor.watched.iter_mut().find(|w| w.monitor == *m) else {
            return;
        };
        let stopped = stopped.map(|(_, why)| why);
        if shown || w.stopped != stopped {
            w.stopped = stopped;
            cx.notify();
        }
        let look = w.look.clone();
        let id = m.entity_id();
        if (self.monitor.bar).update(cx, |b, cx| b.heard(id, answer, cx)) {
            look.seen();
        }
    }

    /// Whether a `df` hangs on the host of this connection, shared by all monitors it ever has.
    fn hangs(&mut self, link: &Seat) -> Arc<Hangs> {
        let all = &mut self.monitor.hangs;
        let known = all.iter().find(|(s, _)| s.same_connection(link));
        let flag = known.map(|(_, f)| f.clone()).unwrap_or_default();
        // For this tab too: it may outlive the one that was first.
        if !all.iter().any(|(s, _)| s.same(link)) {
            all.push((link.clone(), flag.clone()));
        }
        flag
    }

    fn watch_host(&mut self, host: Host, cx: &mut Context<Self>) {
        let hangs = self.hangs(&host.link);
        let monitor = cx.new(|_| Monitor::new(host.link.channels(), hangs));
        let key = host.key.clone();
        let sub = cx.observe(&monitor, move |ws: &mut Workspace, m, cx| {
            ws.monitor_news(&m, key.as_deref(), cx)
        });
        let look = monitor.read(cx).look.clone();
        look.want_processes(self.monitor_lists_processes());
        monitor.update(cx, |m, cx| m.start(cx));
        self.monitor.watched.push(Watched {
            link: host.link,
            monitor,
            look,
            stopped: None,
            _sub: sub,
        });
        if self.monitor.watched.len() > KEPT {
            self.monitor.watched.remove(0);
        }
    }

    fn remember_not_linux(&mut self, key: &str) {
        if self.monitor_not.iter().any(|k| k == key) {
            return;
        }
        self.monitor_not.push(key.to_owned());
        let over = self.monitor_not.len().saturating_sub(REMEMBERED);
        self.monitor_not.drain(..over);
        self.save_settings();
    }

    /// The session of `host` says from now on whether its host is asked. False: there is none that can be written to.
    fn session_monitored(&mut self, host: &Host, on: bool) -> bool {
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        let Some(mut e) = (host.session.as_deref()).and_then(|id| store.get(id).cloned()) else {
            return false;
        };
        e.ssh.no_monitor = !on;
        match store.update(e) {
            Ok(_) => true,
            Err(err) => {
                self.banner = Some(tr!("Couldn't update the session: {err}", err = err));
                false
            }
        }
    }

    /// Start or Retry, for the host in front: `link` and `prod` are what the pressed button was drawn for.
    fn start_monitor(&mut self, link: &Seat, prod: bool, cx: &mut Context<Self>) {
        let Front::Host(host) = self.monitor_front(cx) else {
            return;
        };
        if !host.link.same(link) || host.prod != prod || (prod && !self.monitor_prod_allowed()) {
            return;
        }
        if host.off && !self.session_monitored(&host, true) {
            cx.notify();
            return;
        }
        let here = |s: &Seat| s.same_connection(link);
        self.monitor.stopped.retain(|s| !here(s));
        if let Some(k) = &host.key
            && self.monitor_not.contains(k)
        {
            self.monitor_not.retain(|o| o != k);
            self.save_settings();
        }
        match self.monitor_on(link).map(|w| w.monitor.clone()) {
            // Pressed twice: once is enough.
            Some(m) => m.update(cx, |m, cx| {
                if matches!(m.phase, Phase::Stopped(_)) {
                    m.start(cx);
                }
            }),
            None => self.watch_host(host, cx),
        }
        cx.notify();
    }

    /// Stop: also for the next connections of a saved session, else for this connection.
    pub(in crate::workspace) fn stop_monitor(&mut self, cx: &mut Context<Self>) {
        if let Front::Host(host) = self.monitor_front(cx) {
            if !self.session_monitored(&host, false) {
                self.monitor.stopped.push(host.link.clone());
            }
            (self.monitor.watched).retain(|w| !w.link.same_connection(&host.link));
        }
        cx.notify();
    }

    /// The name and PROD mark for the panel's head, and what is under it.
    pub(super) fn monitor_body(&self, cx: &mut Context<Self>) -> (String, bool, gpui::AnyElement) {
        TEXTS.set(0);
        let host = match &self.monitor.front {
            Some(Front::Host(h)) => h.clone(),
            Some(Front::None(label, prod, why)) => {
                return (label.clone(), *prod, self.monitor_page(vec![say(*why)]));
            }
            None => return (String::new(), false, self.monitor_page(Vec::new())),
        };
        let mut body: Vec<gpui::AnyElement> = Vec::new();
        match self.monitor_of(&host) {
            None => {
                // Without a reason it is asked by the next draw that is seen.
                let why = self.monitor_quiet(&host);
                body.extend(why.map(|why| say(why.why())));
                if !matches!(why, None | Some(Quiet::Prod)) {
                    let what = if self.monitor_in_bar(&host) {
                        tr!(
                            "Start runs one read-only shell command on this host and asks it for its load every two seconds while this tab is in front, also with this panel closed: the status bar shows it. Nothing is installed; the host may log the command."
                        )
                    } else {
                        tr!(
                            "Start runs one read-only shell command on this host and asks it for its load every two seconds while this panel is shown. Nothing is installed; the host may log the command."
                        )
                    };
                    body.push(say(what));
                    body.push(self.monitor_button(
                        "monitor-start",
                        tr!(ctx = "host monitor", "Start"),
                        &host,
                        cx,
                    ));
                }
            }
            Some(w) => {
                let m = w.monitor.read(cx);
                let (phase, shot, hang) = (m.phase.clone(), m.shot.clone(), m.df_hangs());
                let retry = self.phase_text(&phase, &mut body);
                if retry {
                    body.push(self.monitor_button(
                        "monitor-retry",
                        tr!(ctx = "host monitor", "Try again"),
                        &host,
                        cx,
                    ));
                }
                if let Some(shot) = &shot {
                    // Old figures never look like new ones.
                    let old = phase != Phase::Running;
                    body.push(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .when(old, |d| d.opacity(0.5))
                            .children(figures(shot))
                            .children(disks(shot, hang))
                            .children(graphics(shot))
                            .into_any_element(),
                    );
                    body.push(self.processes_head(cx));
                    if self.monitor.processes {
                        body.push(
                            div()
                                .when(old, |d| d.opacity(0.5))
                                .child(processes(shot))
                                .into_any_element(),
                        );
                        body.push(
                            div()
                                .flex()
                                .child(
                                    Self::button_kind(
                                        "monitor-all-processes",
                                        "",
                                        tr!(ctx = "host monitor", "All processes\u{2026}"),
                                        ButtonKind::Ghost,
                                    )
                                    .debug_selector(|| "monitor-all-processes".into())
                                    .on_click(cx.listener(
                                        |ws, _, window, cx| ws.open_processes(window, cx),
                                    )),
                                )
                                .into_any_element(),
                        );
                    }
                }
                body.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .pt_1()
                        .child(
                            Self::button_kind(
                                "monitor-stop",
                                "",
                                tr!(ctx = "host monitor", "Stop"),
                                ButtonKind::Ghost,
                            )
                            .h(px(24.0))
                            .debug_selector(|| "monitor-stop".into())
                            .on_click(cx.listener(|ws, _, _, cx| ws.stop_monitor(cx))),
                        )
                        .children(self.monitor_bar_button(cx))
                        .into_any_element(),
                );
            }
        }
        (host.label, host.prod, self.monitor_page(body))
    }

    fn monitor_page(&self, body: Vec<gpui::AnyElement>) -> gpui::AnyElement {
        crate::page_scroll::tracked(
            "side-monitor-body-bar",
            div().flex_1().min_h_0().flex().flex_col(),
            &self.monitor.scroll,
            div()
                .id("side-monitor-body")
                .debug_selector(|| "side-monitor-body".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.monitor.scroll)
                .pl_1()
                // The figures stand at the right edge: the bar has its own room beside them.
                .pr(px(crate::page_scroll::ROOM))
                .flex()
                .flex_col()
                .gap_1()
                .text_size(px(size::UI_SECONDARY))
                .children(body),
        )
        .into_any_element()
    }

    fn monitor_button(
        &self,
        id: &'static str,
        label: &'static str,
        host: &Host,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (link, prod) = (host.link.clone(), host.prod);
        // An own id for PROD: the keyboard on another tab's Start doesn't end up on this one.
        let element: gpui::ElementId = (id, usize::from(prod)).into();
        div()
            .flex()
            .py_1()
            .child(
                // Never the primary look: on a PROD host nothing here should invite a press.
                Self::button_kind(element, "", label, ButtonKind::Secondary)
                    .debug_selector(move || id.into())
                    .on_click(cx.listener(move |ws, _, _, cx| ws.start_monitor(&link, prod, cx))),
            )
            .into_any_element()
    }

    /// Says what is going on when it isn't simply running. Whether to offer another try.
    fn phase_text(&self, phase: &Phase, body: &mut Vec<gpui::AnyElement>) -> bool {
        let stopped = match phase {
            Phase::Running => return false,
            Phase::Off | Phase::Starting => {
                body.push(announce(tr!("Asking the host\u{2026}")));
                return false;
            }
            Phase::Away => {
                body.push(announce(tr!(ctx = "host monitor", "Paused")));
                return false;
            }
            Phase::NoAnswer => {
                body.push(announce(tr!(
                    "No answer from the host. Asking once more\u{2026}"
                )));
                return false;
            }
            Phase::Stopped(s) => s,
        };
        body.push(announce(why_stopped(stopped)));
        match stopped {
            Stopped::NotAShell(said) if !said.is_empty() => {
                body.push(announce(tr!("It said: {text}", text = said)));
            }
            _ => {}
        }
        !matches!(stopped, Stopped::Disconnected)
    }

    /// The setting, where somebody looks for it who wants the figures without the panel. Not when a policy holds it.
    fn monitor_bar_button(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let locked = settings_page::Policy::current().lock_of(super::status_monitor::SETTING);
        let label = if self.monitor_bar {
            tr!(ctx = "host monitor", "Hide from the status bar")
        } else {
            tr!(ctx = "host monitor", "Show in the status bar")
        };
        locked.is_none().then(|| {
            Self::button_kind("monitor-in-bar", "", label, ButtonKind::Ghost)
                .h(px(24.0))
                .debug_selector(|| "monitor-in-bar".into())
                .on_click(cx.listener(|ws, _, _, cx| ws.toggle_monitor_bar(cx)))
                .into_any_element()
        })
    }

    pub(super) fn toggle_monitor_bar(&mut self, cx: &mut Context<Self>) {
        self.monitor_bar = !self.monitor_bar;
        self.save_settings();
        cx.notify();
    }

    fn processes_head(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let open = self.monitor.processes;
        let title = tr!(ctx = "host monitor", "Processes");
        focusable_flat(div().id("monitor-processes"))
            .debug_selector(|| "monitor-processes".into())
            .role(gpui::Role::Button)
            .aria_expanded(open)
            .aria_label(title)
            .flex()
            .items_center()
            .gap_1()
            .h(px(24.0))
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .tooltip(crate::files_panel::tip(
                tr!("The busiest processes this account can see"),
                &[],
            ))
            .on_click(cx.listener(|ws, _, _, cx| {
                ws.monitor.processes = !ws.monitor.processes;
                cx.notify();
            }))
            .child(icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.0,
                color::TEXT_TERTIARY,
            ))
            .child(
                div()
                    .flex_1()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(title),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("100% = one CPU")),
                )
            })
            .into_any_element()
    }
}

/// What is remembered of a host that isn't a Linux host.
fn host_key(e: &Entry, port: Option<u16>) -> String {
    let port = port.unwrap_or(22);
    format!("{} {}:{port}", e.id, e.host.to_ascii_lowercase())
}

fn session_key(e: &Entry) -> String {
    host_key(e, e.port)
}

pub(super) fn why_stopped(s: &Stopped) -> String {
    match s {
        Stopped::NotAShell(_) => {
            tr!("This host doesn't answer like a Linux shell, so it isn't watched.").to_owned()
        }
        Stopped::NotLinux(system) => tr!(
            "Only Linux hosts can be watched. This one says it runs {system}.",
            system = system
        ),
        Stopped::Refused(e) => tr!("The server opened no channel for it: {reason}", reason = e),
        Stopped::Silent => tr!("The host stopped answering.").to_owned(),
        Stopped::Disconnected => tr!("The connection has ended.").to_owned(),
    }
}

thread_local! {
    /// How many texts of the panel this draw has made.
    static TEXTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The next text of the panel, to select and copy (APP-130). They are made in the order in which they stand.
fn panel_text(text: impl Into<gpui::SharedString>) -> crate::select_text::SelectText {
    let at = TEXTS.replace(TEXTS.get() + 1);
    crate::select_text::select_text("side-monitor", at, text) // l10n: not-ui id
}

fn say(text: impl Into<gpui::SharedString>) -> gpui::AnyElement {
    div()
        .text_color(c(color::TEXT_TERTIARY))
        .child(panel_text(text))
        .into_any_element()
}

/// Like [`say`], and read out when it changes.
fn announce(text: impl Into<gpui::SharedString>) -> gpui::AnyElement {
    let text = text.into();
    div()
        .id(gpui::ElementId::Name(text.clone()))
        .role(gpui::Role::Status)
        .aria_label(text.clone())
        .child(say(text))
        .into_any_element()
}

/// One figure: what it is, and its value at the right edge.
fn line(what: impl Into<gpui::SharedString>, value: String) -> gpui::Div {
    let what = what.into();
    let name = what.clone();
    div()
        .flex()
        .items_baseline()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                // Paths differ at their end.
                .text_ellipsis_middle()
                .text_color(c(color::TEXT_SECONDARY))
                .child(panel_text(what)),
        )
        .child(
            div()
                .debug_selector(move || format!("monitor-figure-{name}"))
                .flex_none()
                .whitespace_nowrap()
                .text_color(c(color::TEXT))
                .child(panel_text(value)),
        )
}

pub(super) fn percent(share: f64) -> String {
    format!("{:.0}%", (share * 100.0).clamp(0.0, 999.0)) // l10n: not-ui a number
}

pub(super) fn bytes(n: u64) -> String {
    crate::file_list::human_size(n)
}

pub(super) fn rate(n: f64) -> String {
    tr!("{size}/s", size = bytes(n.max(0.0) as u64))
}

/// A full-width bar, `share` of it filled. Its number is in the line above it.
fn bar(share: f64) -> gpui::Div {
    div()
        .h(px(4.0))
        .w_full()
        .rounded(px(2.0))
        .bg(c(theme::segment_track()))
        .child(
            div()
                .h_full()
                .w(gpui::relative(share.clamp(0.0, 1.0) as f32))
                .rounded(px(2.0))
                .bg(c(color::ACCENT)),
        )
}

/// The last minutes as thin columns, newest at the right; a gap where nothing was asked. `heights` are 0 to 1.
fn columns(id: &'static str, spoken: String, heights: Vec<Option<f32>>) -> gpui::AnyElement {
    div()
        .id(id)
        .role(gpui::Role::Image)
        .aria_label(spoken)
        .h(px(24.0))
        .w_full()
        .rounded(px(size::R_SM))
        .bg(c(theme::segment_track()))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let step = b.size.width / myxterm_monitor::POINTS as f32;
                    for (i, h) in heights.iter().rev().enumerate() {
                        let Some(h) = h else { continue };
                        // An idle host still shows a line, so that it differs from "not asked".
                        let h = (b.size.height * h.clamp(0.0, 1.0)).max(px(1.0));
                        let x = b.right() - step * (i + 1) as f32;
                        let column = gpui::Bounds::new(
                            gpui::point(x, b.bottom() - h),
                            gpui_size(step.max(px(1.0)), h),
                        );
                        window.paint_quad(fill(column, c(color::ACCENT)));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn figures(s: &Shot) -> Vec<gpui::AnyElement> {
    let f = &s.figures;
    let mut out: Vec<gpui::AnyElement> = Vec::new();
    let unknown = || "\u{2013}".to_string();
    let cpu = f.cpu.map_or_else(unknown, |v| percent(v.into()));
    let what = match s.limits.cpus {
        Some(n) => trn!(n = n, one = "CPU ({n} core)", other = "CPU ({n} cores)"),
        None => tr!(ctx = "host monitor", "CPU").to_string(),
    };
    out.push(line(what, cpu).into_any_element());
    let points = |of: &dyn Fn(&Point) -> f32| -> Vec<Option<f32>> {
        s.points.iter().map(|p| p.as_ref().map(of)).collect()
    };
    if s.points.iter().any(Option::is_some) {
        let all = points(&|p| p.cpu);
        let (low, high) = all
            .iter()
            .flatten()
            .fold((1.0f32, 0.0f32), |(l, h), v| (l.min(*v), h.max(*v)));
        let spoken = tr!(
            "CPU over the last minutes: {low} to {high}",
            low = percent(low.into()),
            high = percent(high.into())
        );
        out.push(columns("monitor-cpu", spoken, all));
    }
    if let Some([a, b, d]) = f.load {
        let v = format!("{a:.2}  {b:.2}  {d:.2}");
        let el = line(tr!("Load"), v)
            .id("monitor-load")
            .tooltip(crate::files_panel::tip(
                tr!("Processes that run or wait, on average over 1, 5 and 15 minutes"),
                &[],
            ));
        out.push(el.into_any_element());
    }
    if let Some(m) = f.memory.filter(|m| m.total > 0) {
        let share = m.used as f64 / m.total as f64;
        let v = format!(
            "{} / {} ({})",
            bytes(m.used),
            bytes(m.total),
            percent(share)
        );
        let what = if m.estimate {
            tr!("Memory (estimate)")
        } else {
            tr!(ctx = "host monitor", "Memory")
        };
        out.push(line(what, v).into_any_element());
        out.push(bar(share).into_any_element());
        let v = if m.swap_total == 0 {
            tr!(ctx = "no swap space", "none").to_string()
        } else {
            format!("{} / {}", bytes(m.swap_used), bytes(m.swap_total)) // l10n: not-ui numbers
        };
        out.push(line(tr!("Swap"), v).into_any_element());
    }
    let mut limits = Vec::new();
    if let Some(n) = s.limits.cpu {
        limits.push(tr!("CPUs: {n}", n = format!("{n:.1}")));
    }
    if let Some(n) = s.limits.memory {
        limits.push(tr!("memory: {n}", n = bytes(n)));
    }
    if !limits.is_empty() {
        out.push(say(tr!(
            "This is a container with its own limits ({limits}). The figures are the whole machine's.",
            limits = limits.join(", ")
        )));
    }
    for (name, down, up) in &f.net {
        let v = format!("\u{2193} {}  \u{2191} {}", rate(*down), rate(*up)); // l10n: not-ui numbers
        out.push(line(name.clone(), v).into_any_element());
    }
    let most = (s.points.iter().flatten()).fold(0.0f64, |m, p| m.max(p.received + p.sent));
    if !f.net.is_empty() && most > 0.0 {
        let all = points(&|p| ((p.received + p.sent) / most) as f32);
        let spoken = tr!(
            "Network over the last minutes: at most {rate}",
            rate = rate(most)
        );
        out.push(columns("monitor-net", spoken, all));
    }
    if let Some(up) = f.uptime_secs {
        out.push(line(tr!("Up for"), up_for(up)).into_any_element());
    }
    out
}

fn up_for(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 {
        tr!("{d} d {h} h", d = d, h = h)
    } else {
        tr!("{h} h {m} min", h = h, m = m)
    }
}

fn disks(s: &Shot, hang: bool) -> Vec<gpui::AnyElement> {
    let mut out = Vec::new();
    if s.no_disks {
        out.push(say(if hang {
            tr!("Disks aren't read on this connection any more: the host's df didn't come back.")
        } else {
            tr!("Disks aren't read on this connection: no answer from the host, or its list of mounts is too long.")
        }));
    }
    let Some(d) = &s.disks else { return out };
    if d.list.is_empty() {
        out.push(say(if d.local_only {
            tr!(
                "Disks aren't read on this host: it has network shares or file systems that a program serves, and its df can't leave them out."
            )
        } else {
            tr!("No disks to show.")
        }));
    }
    for (i, m) in d.list.iter().enumerate() {
        let share = f64::from(m.percent) / 100.0;
        let whole = tr!(
            "{path}: {used} of {total} used ({device})",
            path = m.path,
            used = bytes(m.used),
            total = bytes(m.total),
            device = m.source
        );
        out.push(
            line(
                m.path.clone(),
                format!("{} / {}", bytes(m.used), bytes(m.total)),
            )
            .id(("monitor-disk", i))
            .role(gpui::Role::ListItem)
            .aria_label(whole.clone())
            .tooltip(crate::files_panel::tip(whole, &[]))
            .child(
                div()
                    .flex_none()
                    .w(px(36.0))
                    .text_right()
                    .text_color(c(color::TEXT))
                    .when(m.percent >= 90, |d| d.font_weight(FontWeight::BOLD))
                    .child(panel_text(percent(share))),
            )
            .into_any_element(),
        );
        out.push(bar(share).into_any_element());
    }
    if d.list.len() == myxterm_monitor::proc::MAX_MOUNTS {
        out.push(say(tr!(
            "Only the {n} fullest are shown.",
            n = d.list.len()
        )));
    }
    if d.local_only && !d.list.is_empty() {
        out.push(say(tr!("Network shares are left out.")));
    }
    out
}

/// "97%, 10 GB / 24 GB, 71 \u{b0}C": what the card tells of it.
pub(super) fn card_figures(card: &Card) -> String {
    let mut v = Vec::new();
    v.extend(card.busy.map(|b| percent(b.into())));
    v.extend((card.used.zip(card.total)).map(|(u, t)| format!("{} / {}", bytes(u), bytes(t))));
    v.extend(card.celsius.map(|n| tr!("{n} \u{b0}C", n = n)));
    v.join(", ")
}

/// The graphics cards, on a host that has the command for them.
fn graphics(s: &Shot) -> Vec<gpui::AnyElement> {
    let mut out = Vec::new();
    if s.no_cards {
        out.push(say(tr!(
            "Graphics cards aren't read: the host's nvidia-smi told of none."
        )));
    }
    for (i, card) in s.cards.iter().enumerate() {
        let name = tr!("Graphics card {n}", n = card.index);
        let whole = format!("{name}: {}, {}", card.name, card_figures(card)); // l10n: not-ui put together from translated parts
        out.push(
            line(name, card_figures(card))
                .id(("monitor-card", i))
                .debug_selector(move || format!("monitor-card-{i}"))
                .role(gpui::Role::ListItem)
                .aria_label(whole.clone())
                .tooltip(crate::files_panel::tip(whole, &[]))
                .into_any_element(),
        );
        out.extend(card.busy.map(|b| bar(b.into()).into_any_element()));
    }
    out
}

fn processes(s: &Shot) -> gpui::AnyElement {
    let list = match &s.processes {
        None if s.no_processes => {
            return announce(tr!(
                "Processes aren't read: no answer from the host. Close and open the list to ask again."
            ));
        }
        None => return say(tr!("Asking the host\u{2026}")),
        Some(Processes::TooMany) => {
            return say(tr!("Too many processes to say which are the busiest."));
        }
        Some(Processes::Busiest(l)) => l,
    };
    div()
        .flex()
        .flex_col()
        .children(list.iter().enumerate().map(|(i, b)| {
            let p = &b.process;
            let name = if p.name.is_empty() {
                format!("({})", p.pid) // l10n: not-ui a number
            } else {
                p.name.clone()
            };
            let whole = tr!("{name}, process {pid}", name = name, pid = p.pid);
            let cpu = b
                .cpu
                .map_or_else(|| "\u{2013}".to_string(), |v| percent(v.into()));
            let memory = s.page.map(|page| bytes(p.pages.saturating_mul(page)));
            line(name, cpu.clone())
                // Not by pid: a made-up name can repeat one.
                .id(("monitor-process", i))
                .role(gpui::Role::ListItem)
                .aria_label(format!("{whole}: {cpu}")) // l10n: not-ui put together from translated parts
                .tooltip(crate::files_panel::tip(whole, &[]))
                .children(memory.map(|m| {
                    div()
                        .flex_none()
                        .w(px(56.0))
                        .text_right()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(panel_text(m))
                }))
        }))
        .into_any_element()
}

#[cfg(test)]
#[path = "sidebar_monitor_tests.rs"]
pub(super) mod tests;
