//! "A long command ended", "a program asks for you", "it went quiet" (TERM-145) as the user sees them: a mark on the
//! background tab, a line in its tooltip and, if switched on, a system notification while MyXterm isn't in front.
//! What makes an alert is in `myxterm_terminal::alerts`.
//!
//! An alert never moves the keyboard focus, the tab shown or a window. Only the user's click on a notification does.
//! What a program sent is shown as its own words inside a sentence of ours, under our own name for the session.

use super::*;
use myxterm_sessions::terminal::BellMode;
use myxterm_terminal::alerts::{Alert, Limiter, State, one_line};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// The choices of "Long means", in seconds. The first one is the shortest command the terminal tells about
/// (`myxterm_terminal::alerts::MIN_LONG`).
pub(crate) const LONG_CHOICES: [u16; 4] = [5, 10, 30, 60];

/// The marks of this window's tabs and what was sent to the system.
pub(super) struct PaneAlerts {
    /// What each pane has to say, by the pane's view, until its tab is shown.
    marks: HashMap<u64, Alert>,
    limiter: Limiter,
    /// Panes whose system notification may still be on the screen.
    sent: HashSet<u64>,
    /// Start of every tag of this run: a click on a notification of an earlier run finds no pane.
    run: String,
    /// The system knows the app's name and where a click goes.
    ready: bool,
    /// When the system's sound was last played for a bell, in whatever pane.
    sound: Option<Instant>,
    #[cfg(test)]
    sounds: usize,
}

impl PaneAlerts {
    pub(super) fn new() -> PaneAlerts {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        PaneAlerts {
            marks: HashMap::new(),
            limiter: Limiter::default(),
            sent: HashSet::new(),
            run: format!("pane-{}-{since:x}-", std::process::id()), // l10n: not-ui tag
            ready: false,
            sound: None,
            #[cfg(test)]
            sounds: 0,
        }
    }

    fn tag(&self, pane: u64) -> String {
        format!("{}{pane}", self.run) // l10n: not-ui tag
    }

    fn pane_of(&self, tag: &str) -> Option<u64> {
        tag.strip_prefix(&self.run)?.parse().ok()
    }
}

/// Why system notifications can't be used here, or `None`. On Windows the system wants the app's name in the registry
/// first, and a portable copy writes nothing there (docs/user/DATA_LOCATIONS.md).
pub(super) fn notify_unavailable(windows: bool, portable: bool) -> Option<&'static str> {
    (windows && portable).then(|| {
        tr!("Not in portable mode: Windows would need an entry in the registry, and a portable copy writes nothing there.")
    })
}

fn notify_unavailable_here() -> Option<&'static str> {
    notify_unavailable(cfg!(windows), myxterm_paths::is_portable())
}

/// Tells the system the app's name, for its notifications. Before the first window when the setting is on (Windows
/// wants it there), else when it is switched on.
pub(crate) fn name_the_app(cx: &App) {
    if notify_unavailable_here().is_none() {
        cx.set_app_identity(crate::about::APP_ID, crate::about::NAME);
    }
}

/// How long a command took, in words.
fn took_text(took: Duration) -> String {
    let s = took.as_secs();
    let (h, m) = (s / 3600, s / 60 % 60);
    if h > 0 {
        tr!("{h} h {m} min", h = h, m = m)
    } else if m > 0 {
        tr!("{m} min {s} s", m = m, s = s % 60)
    } else {
        tr!(ctx = "duration", "{s} s", s = s)
    }
}

/// An alert as one sentence of ours; a program's own words are in quotes.
fn sentence(alert: &Alert) -> String {
    match alert {
        Alert::CommandDone { took, exit, .. } => {
            let took = took_text(*took);
            match exit {
                None | Some(0) => tr!("Command finished after {took}", took = took),
                Some(code) => tr!(
                    "Command failed after {took} (exit code {code})",
                    took = took,
                    code = code
                ),
            }
        }
        Alert::Message { title, body } => tr!(
            "Message from the program: \u{201c}{text}\u{201d}",
            text = one_line(title, body)
        ),
        Alert::Bell => tr!("The program rang the bell").to_string(),
        Alert::Found { word, line } => tr!(
            "\u{201c}{word}\u{201d} appeared: \u{201c}{line}\u{201d}",
            word = word,
            line = line
        ),
        Alert::Quiet => went_quiet(),
    }
}

/// Also the note in the pane itself.
pub(crate) fn went_quiet() -> String {
    tr!(
        "Quiet: no output for {n} s",
        n = myxterm_terminal::alerts::QUIET_AFTER.as_secs()
    )
}

/// The mark on a background tab's icon, in place of the "new output" dot. Each kind has its own shape, not only its
/// own colour; like the dot it takes no room, so the pill keeps its width.
pub(super) fn mark(i: usize, state: State) -> gpui::AnyElement {
    let at = |name: &'static str| {
        div()
            .debug_selector(move || format!("tab-alert-{name}-{i}"))
            .absolute()
            .top(px(-4.0))
            .right(px(-5.0))
            .size(px(12.0))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(c(color::APP))
    };
    match state {
        State::Done => {
            at("done")
                .rounded_full()
                .bg(c(color::OK))
                .child(icon("check", 9.0, color::ON_FILL))
        }
        State::Failed => at("failed")
            .rounded(px(2.0))
            .bg(c(color::ERROR))
            .child(icon("close", 9.0, color::ON_FILL)),
        State::Waiting => at("waiting").rounded(px(2.0)).bg(c(color::APP)).child(icon(
            "warning",
            12.0,
            color::WARN,
        )),
    }
    .into_any_element()
}

impl Workspace {
    /// Tab and pane index of the pane with view `id`.
    fn place_of(&self, id: u64) -> Option<(usize, usize)> {
        self.tabs.iter().enumerate().find_map(|(ti, t)| match t {
            Tab::Terminal(t) => (t.panes.iter())
                .position(|p| p.view.entity_id().as_u64() == id)
                .map(|pi| (ti, pi)),
            _ => None,
        })
    }

    /// The most important alert of a tab's panes, for its mark.
    pub(super) fn tab_alert(&self, tab: &Tab) -> Option<State> {
        let Tab::Terminal(t) = tab else {
            return None;
        };
        (t.panes.iter())
            .filter_map(|p| self.alerts.marks.get(&p.view.entity_id().as_u64()))
            .map(Alert::state)
            .max()
    }

    /// The alerts of a tab in words, one line a pane (a split's with the pane's number).
    pub(super) fn tab_alert_lines(&self, tab: &Tab) -> Vec<String> {
        let Tab::Terminal(t) = tab else {
            return Vec::new();
        };
        let several = t.panes.len() > 1;
        (t.panes.iter().enumerate())
            .filter_map(|(i, p)| {
                let line = sentence(self.alerts.marks.get(&p.view.entity_id().as_u64())?);
                Some(if several {
                    format!("{}. {line}", i + 1) // l10n: not-ui a number and a sentence
                } else {
                    line
                })
            })
            .collect()
    }

    /// Whether the settings let this alert through.
    fn alert_wanted(&self, alert: &Alert) -> bool {
        match alert {
            // The user asked for these by hand; a bell comes through `bell_rang`.
            Alert::Quiet | Alert::Bell | Alert::Found { .. } => true,
            Alert::Message { .. } => self.alert_mark,
            Alert::CommandDone { took, .. } => {
                self.alert_mark && *took >= Duration::from_secs(u64::from(self.alert_after))
            }
        }
    }

    fn bell_mode(&self, view: &Entity<TerminalView>, cx: &App) -> BellMode {
        view.read(cx).options().bell.unwrap_or(self.bell)
    }

    /// A program rang the bell, at most once a second per pane (`pane_bell.rs`). The edge only shows where the pane
    /// does: a tab in the background is never drawn for it.
    pub(super) fn bell_rang(
        &mut self,
        view: &Entity<TerminalView>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match self.bell_mode(view, cx) {
            BellMode::Off => return,
            BellMode::Mark => {}
            BellMode::Flash => {
                let at = self.place_of(view.entity_id().as_u64());
                if at.is_some_and(|(ti, _)| self.is_shown(ti)) {
                    view.update(cx, |v, cx| v.show_bell_edge(cx));
                }
            }
            BellMode::Sound => {
                let now = cx.background_executor().now();
                let last = self.alerts.sound;
                // Ten tabs that ring together make one sound.
                if last.is_none_or(|t| now.duration_since(t) >= crate::terminal_view::BELL_REST) {
                    self.alerts.sound = Some(now);
                    window.play_system_bell();
                    #[cfg(test)]
                    {
                        self.alerts.sounds += 1;
                    }
                }
            }
        }
        self.pane_alert(view, &Alert::Bell, cx);
    }

    /// Something happened in a pane: its background tab is marked, and the system tells it if the user wants that and
    /// no window of MyXterm is in front.
    pub(super) fn pane_alert(
        &mut self,
        view: &Entity<TerminalView>,
        alert: &Alert,
        cx: &mut Context<Self>,
    ) {
        let id = view.entity_id().as_u64();
        let Some((ti, pi)) = self.place_of(id) else {
            return;
        };
        // Behind the lock nobody looks at anything.
        let in_front =
            !self.is_locked() && (cx.active_window().is_some() || self.drop_in_front(ti));
        let shown = self.is_shown(ti);
        // The user is looking at it. (So vim, less or top left by hand says nothing either.)
        if (shown && in_front) || !self.alert_wanted(alert) {
            return;
        }
        if !shown {
            let old = self.alerts.marks.get(&id);
            if old.is_none_or(|old| alert.replaces(old)) {
                // The same kind again (a program that sends messages without end) redraws nothing: the tooltip reads
                // the latest one when it is drawn.
                let redraw = old.map(Alert::state) != Some(alert.state());
                self.alerts.marks.insert(id, alert.clone());
                if redraw {
                    cx.notify();
                }
            }
        }
        if !in_front && self.alert_notify && notify_unavailable_here().is_none() {
            self.notify_system(ti, pi, alert, cx);
        }
    }

    fn notify_system(&mut self, ti: usize, pi: usize, alert: &Alert, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let pane = &t.panes[pi];
        let id = pane.view.entity_id().as_u64();
        // Our name for it: the saved session's, else what was typed to open it. Never what the other side calls itself.
        let name = (pane.session.as_deref())
            .and_then(|id| self.entry_by_id(id))
            .map(|e| e.name.clone())
            .unwrap_or_else(|| pane.view.read(cx).identity().default_title());
        let prod = self.pane_is_prod(pane, cx);
        if !self.alerts.limiter.allow(id, Instant::now()) {
            return;
        }
        // Notifications of the system are in the picture of a shared screen (SRV-102, review M9).
        if crate::share_lock::sharing() {
            return;
        }
        let title = if prod {
            format!("PROD \u{b7} {name}") // l10n: not-ui plate and a session's name
        } else {
            name
        };
        self.post(self.alerts.tag(id), title, sentence(alert), cx);
        self.alerts.sent.insert(id);
    }

    fn post(&mut self, tag: String, title: String, body: String, cx: &mut Context<Self>) {
        self.prepare_notifications(cx);
        // APP-110: whose name and what it said are behind the lock.
        let (title, body) = match self.is_locked() {
            true => (
                "MyXterm".to_owned(), // l10n: not-ui the app's name
                tr!("Something in MyXterm needs you. Unlock it to see what.").to_owned(),
            ),
            false => (title, body),
        };
        cx.show_system_notification(gpui::SystemNotification {
            tag: tag.into(),
            title: title.into(),
            body: crate::platform::notification_body(&body).into(),
            actions: Vec::new(),
        });
    }

    /// Takes back what the system still shows: names and words of the sessions.
    pub(super) fn forget_notifications(&mut self, cx: &mut Context<Self>) {
        for id in std::mem::take(&mut self.alerts.sent) {
            cx.dismiss_system_notification(&self.alerts.tag(id))
                .detach();
        }
    }

    /// Once a run, when the first notification is about to be shown: where a click on one goes.
    fn prepare_notifications(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.alerts.ready, true) {
            return;
        }
        name_the_app(cx);
        let ws = cx.weak_entity();
        cx.on_system_notification_response(move |r, cx| {
            let _ = ws.update(cx, |ws, cx| ws.notification_clicked(&r.tag, cx));
        });
    }

    /// The user clicked a notification: its window comes to the front and shows that pane. The only way an alert
    /// moves anything, and it is the user's own act. A question or a name being typed there stays where it is.
    fn notification_clicked(&mut self, tag: &str, cx: &mut Context<Self>) {
        if crate::share_lock::on()
            || self.way_in(app_lock::WayIn::Notification, cx) != app_lock::Pass::Go
        {
            return;
        }
        let Some(id) = self.alerts.pane_of(tag) else {
            return;
        };
        let Some((ti, _)) = self.place_of(id) else {
            return;
        };
        let s = self.strip_of(ti);
        if self.tray_hidden() {
            self.tray_show(true, cx);
        }
        // TERM-101: its window is hidden, or closed until the next press.
        if self.strip_hidden(s) {
            if let Some((ti, pi)) = self.place_of(id) {
                if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
                    t.focused = pi;
                }
                self.tmux_files_to_front(ti, cx);
                self.set_active(s, ti);
            }
            self.drop_show(cx);
            return;
        }
        let win = self.strips[s].win;
        self.in_strip(win, cx, move |ws, window, cx| {
            cx.activate(true);
            window.activate_window();
            if ws.move_blocked().is_some() {
                return;
            }
            let Some((ti, pi)) = ws.place_of(id) else {
                return;
            };
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) {
                t.focused = pi;
            }
            ws.activate(ti, window, cx);
            cx.notify();
        });
    }

    /// A shown tab has no mark, a closed pane has none either; what the user can see now needs no notification.
    /// Called with every change of the workspace: costs nothing while there is no alert.
    pub(super) fn sync_alerts(&mut self, in_front: bool, cx: &mut Context<Self>) {
        if self.alerts.marks.is_empty() && self.alerts.sent.is_empty() {
            return;
        }
        // Whether each pane's tab is shown; `None`: the pane is closed.
        let shown = |ws: &Workspace, id: u64| ws.place_of(id).map(|(ti, _)| ws.is_shown(ti));
        let marks = std::mem::take(&mut self.alerts.marks);
        self.alerts.marks = (marks.into_iter())
            .filter(|(id, _)| shown(self, *id) == Some(false))
            .collect();
        let sent = std::mem::take(&mut self.alerts.sent);
        for id in sent {
            match shown(self, id) {
                Some(false) => {
                    self.alerts.sent.insert(id);
                }
                Some(true) if !in_front => {
                    self.alerts.sent.insert(id);
                }
                _ => cx
                    .dismiss_system_notification(&self.alerts.tag(id))
                    .detach(),
            }
        }
    }

    /// "Mark the tab when a long command ends" changed: off takes the marks away that it had made.
    pub(super) fn alert_mark_changed(&mut self) {
        if !self.alert_mark {
            (self.alerts.marks)
                .retain(|_, a| matches!(a, Alert::Quiet | Alert::Bell | Alert::Found { .. }));
        }
    }

    /// "Bell" changed: off takes the marks away that it had made.
    pub(super) fn set_bell(&mut self, mode: BellMode, cx: &App) {
        self.bell = mode;
        let off: HashSet<u64> = (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .filter(|p| self.bell_mode(&p.view, cx) == BellMode::Off)
            .map(|p| p.view.entity_id().as_u64())
            .collect();
        (self.alerts.marks).retain(|id, a| *a != Alert::Bell || !off.contains(id));
    }

    /// The user switched system notifications on or off here. On shows one at once: macOS asks for the permission at the
    /// first one, and the user sees whether his system shows them at all.
    pub(super) fn set_alert_notify(&mut self, on: bool, cx: &mut Context<Self>) {
        self.alert_notify = on && notify_unavailable_here().is_none();
        if self.alert_notify {
            self.post(
                format!("{}on", self.alerts.run), // l10n: not-ui tag
                crate::about::NAME.into(),
                tr!("Notifications are on: this is how you hear of a long command that ended.")
                    .into(),
                cx,
            );
        }
    }

    pub(super) fn alert_notify_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let why = notify_unavailable_here();
        div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .child(self.switch(
                "set-alert-notify",
                self.alert_notify && why.is_none(),
                enabled && why.is_none(),
                cx,
                |ws, _, cx| {
                    ws.set_alert_notify(!ws.alert_notify, cx);
                    ws.save_settings();
                    cx.notify();
                },
            ))
            .children(why.map(|w| {
                div()
                    .max_w(px(360.0))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(w)
            }))
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "pane_alerts_tests.rs"]
mod tests;
