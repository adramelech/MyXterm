//! Automatic reconnect in the workspace (issue #327): one scheduler for the app and one one-shot timer armed for the
//! nearest deadline (Fable S1: nothing wakes between tries, whatever the number of waiting panes). The pane's own
//! state and its bar are in `terminal_view.rs`; the words and the classification in `auto_reconnect.rs`.
//!
//! A try is the pane's normal reconnect with nobody at it: the built-in engine signs in with keys and the agent only,
//! shows no card and releases no stored secret (`unattended`); everything is re-checked when the timer fires (M11).

use super::*;
use crate::auto_reconnect::{Auto, SessionFacts};
use myxterm_auto_reconnect::{
    Due, Facts, Outcome, Scheduler, SleepWatch, Stop, awake, eligible, wake_window,
};
use std::time::{Duration, Instant, SystemTime};

/// So often it is looked whether something that is due may start again.
const LATER: Duration = Duration::from_secs(1);

/// The workspace's automatic-reconnect state.
pub(crate) struct AutoState {
    pub(crate) scheduler: Scheduler,
    /// The single one-shot timer; replaced (and so cancelled) whenever the nearest deadline changes.
    pub(crate) timer: Option<gpui::Task<()>>,
    /// The deadline the timer is armed for.
    pub(crate) armed_for: Option<Instant>,
    /// Notices a sleep between two of its observations (Fable code review 3): fed at every loss, fire, try end and
    /// typed key, and when a window becomes active.
    pub(crate) sleep: SleepWatch,
    /// Each pane's session fingerprint when the user last connected it (Fable code review S18): an edit made while
    /// it was up stops the automatic reconnect too, as one made while it waits does.
    pub(crate) connected_rev: std::collections::HashMap<u64, u64>,
    /// Tests: the facts every pane reports, in place of the saved session's.
    #[cfg(test)]
    pub(crate) facts_for_test: Option<Facts>,
}

impl Default for AutoState {
    fn default() -> Self {
        AutoState {
            scheduler: Scheduler::default(),
            timer: None,
            armed_for: None,
            // Fable recheck R1b: a first reading now, so the first loss after a sleep is seen as one.
            sleep: SleepWatch::started(Instant::now(), SystemTime::now(), awake()),
            connected_rev: Default::default(),
            #[cfg(test)]
            facts_for_test: None,
        }
    }
}

impl Workspace {
    /// How long after a wake this pane's loss is still the sleep's (Fable recheck R1a): its own keepalive (and its
    /// jump hosts'), three missed answers, as the built-in engine counts them.
    fn auto_wake_window(&self, view: &Entity<TerminalView>, cx: &App) -> Duration {
        let default = myxterm_ssh::Keepalive::default();
        let secs = |e: &myxterm_sessions::Entry| {
            e.ssh
                .keepalive_secs
                .map_or(default.interval, |s| Duration::from_secs(u64::from(s)))
        };
        let session = self.auto_session_of(view);
        let entry = session.as_deref().and_then(|id| self.entry_by_id(id));
        let jumps = match view.read(cx).identity() {
            Identity::Ssh(t) => self.jump_sessions(t.jump.as_deref()),
            _ => Vec::new(),
        };
        let longest = entry
            .into_iter()
            .chain(jumps.iter())
            .map(secs)
            .max()
            .unwrap_or(default.interval);
        wake_window(longest, default.max_missed as u32)
    }

    /// The pane with this id, wherever it is.
    fn auto_pane(&self, id: u64) -> Option<(Entity<TerminalView>, Option<String>)> {
        self.tabs.iter().find_map(|t| match t {
            Tab::Terminal(tt) => tt
                .panes
                .iter()
                .find(|p| p.view.entity_id().as_u64() == id)
                .map(|p| (p.view.clone(), p.session.clone())),
            _ => None,
        })
    }

    fn auto_session_of(&self, view: &Entity<TerminalView>) -> Option<String> {
        self.auto_pane(view.entity_id().as_u64())
            .and_then(|(_, s)| s)
    }

    /// The facts, the session's fingerprint, and the budget's destination and first hop for `view`, read fresh
    /// (Fable M11, code review 8).
    pub(super) fn auto_facts(
        &self,
        view: &Entity<TerminalView>,
        cx: &App,
    ) -> (Facts, u64, String, String) {
        #[cfg(test)]
        if let Some(f) = self.auto.facts_for_test {
            return (f, 0, "test@host:22".into(), "test@host:22".into());
        }
        let session = self.auto_session_of(view);
        let entry = session.as_deref().and_then(|id| self.entry_by_id(id));
        let v = view.read(cx);
        let container = matches!(v.identity(), Identity::Ssh(t) if t.container.is_some());
        let (builtin, jumps, dest, hop) = match v.identity() {
            Identity::Ssh(t) => (
                t.is_builtin(),
                self.jump_sessions(t.jump.as_deref()),
                crate::auto_reconnect::destination(
                    t.user.as_deref(),
                    &t.host,
                    t.port.unwrap_or(22),
                    t.jump.as_deref(),
                ),
                crate::auto_reconnect::first_hop(
                    t.user.as_deref(),
                    &t.host,
                    t.port.unwrap_or(22),
                    t.jump.as_deref(),
                ),
            ),
            _ => (false, Vec::new(), String::new(), String::new()),
        };
        let facts = crate::auto_reconnect::facts(
            self.auto_reconnect,
            super::settings_page::Policy::default()
                .lock_of("auto_reconnect")
                .is_some(),
            &SessionFacts {
                entry,
                prod: v.link().prod() || self.session_is_prod(session.as_deref()),
                jumps: &jumps,
                builtin_engine: builtin,
                container,
                was_up: v.was_up(),
            },
        );
        (
            facts,
            crate::auto_reconnect::revision(entry, &jumps),
            dest,
            hop,
        )
    }

    /// Feeds the sleep watch. A sleep just noticed stops every automatic reconnect, running tries included: the
    /// network after a wake may be another one (Fable M12, code review 3). Whether a sleep was noticed recently.
    pub(super) fn auto_observe_sleep(&mut self, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        if self.auto.sleep.observe(now, SystemTime::now(), awake()) {
            let stopped = self.auto.scheduler.stop_all(Stop::Slept);
            for (pane, why) in stopped {
                if let Some((view, _)) = self.auto_pane(pane) {
                    let text = crate::auto_reconnect::stop_text(why);
                    view.update(cx, |v, cx| v.stop_auto_with(Auto::Stopped(text), cx));
                }
            }
            self.auto_arm(cx);
        }
        self.auto.sleep.woke_recently(now)
    }

    /// Whether the computer woke within this pane's own window (Fable recheck R1a); feeds the watch first.
    fn auto_woke_for(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) -> bool {
        self.auto_observe_sleep(cx);
        let window = self.auto_wake_window(view, cx);
        self.auto.sleep.woke_within(Instant::now(), window)
    }

    /// Every waiting pane's bar shows the scheduler's time for its next try (a probe's result moves the others).
    fn auto_refresh_waiting(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let views: Vec<Entity<TerminalView>> = self
            .tabs
            .iter()
            .filter_map(|t| match t {
                Tab::Terminal(tt) => Some(tt.panes.iter().map(|p| p.view.clone())),
                _ => None,
            })
            .flatten()
            .collect();
        for view in views {
            let pane = view.entity_id().as_u64();
            let Auto::Waiting { token, .. } = *view.read(cx).auto() else {
                continue;
            };
            if let Some(at) = self.auto.scheduler.due_at(pane) {
                let at = crate::auto_reconnect::clock_in(at.saturating_duration_since(now));
                view.update(cx, |v, cx| v.set_auto(Auto::Waiting { token, at }, cx));
            }
        }
    }

    /// A pane went away (closed, its tab closed): the scheduler forgets it, so a try of its never holds a slot.
    pub(super) fn auto_released(&mut self, pane: u64, cx: &mut Context<Self>) {
        self.auto.scheduler.forget(pane);
        self.auto.connected_rev.remove(&pane);
        self.auto_arm(cx);
    }

    /// The user connected this pane (opened, or reconnected it themselves): what the session looked like then.
    pub(super) fn auto_note_connect(&mut self, view: &Entity<TerminalView>, cx: &App) {
        let (_, revision, _, _) = self.auto_facts(view, cx);
        self.auto
            .connected_rev
            .insert(view.entity_id().as_u64(), revision);
        // Fable recheck R2: the user signed in themselves; the agent may be used unattended again.
        self.auto.scheduler.agent_answered();
    }

    /// A pane's session ended. An automatic try that ended reports to the scheduler; otherwise a lost link of an
    /// eligible pane arms its first try, and an ineligible one says why on its bar.
    pub(super) fn auto_exited(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let pane = view.entity_id().as_u64();
        let woke = self.auto_woke_for(view, cx);
        let (now, wall) = (Instant::now(), SystemTime::now());
        // A try stopped while it ran (a sibling's failure, a sleep): its end is not a result.
        if view.read(cx).auto_aborted() {
            self.auto.scheduler.stop(pane);
            self.auto_arm(cx);
            return;
        }
        if let Some((token, attempt)) = view.update(cx, |v, _| v.take_auto_result()) {
            let outcome = self
                .auto
                .scheduler
                .attempt_ended(pane, token, attempt, now, wall);
            self.auto_apply(outcome, pane, cx);
            self.auto_refresh_waiting(cx);
            self.auto_arm(cx);
            return;
        }
        let (by_user, end) = {
            let v = view.read(cx);
            (v.link().is_by_user(), v.end_kind())
        };
        // One of them brings all windows of a tmux session back, when the user says so (TERM-113).
        let tmux = view.read(cx).tmux().is_some();
        if by_user || tmux || !crate::auto_reconnect::end_of(end).may_retry() {
            self.auto.scheduler.stop(pane);
            view.update(cx, |v, cx| v.set_auto(Auto::Off, cx));
            self.auto_arm(cx);
            return;
        }
        let (facts, now_rev, dest, hop) = self.auto_facts(view, cx);
        let revision = self
            .auto
            .connected_rev
            .get(&pane)
            .copied()
            .unwrap_or(now_rev);
        let auto = match eligible(&facts) {
            Err(n) => match crate::auto_reconnect::not_auto_text(n) {
                Some(why) => Auto::Ineligible(why),
                None => Auto::Off,
            },
            // Lost a moment after a wake: the old network's connection ending, not a reason to try on this one.
            Ok(()) if woke => Auto::Stopped(crate::auto_reconnect::stop_text(Stop::Slept)),
            // Fable recheck R2: the agent asked someone since the user last signed in; a key or agent session would
            // ask again.
            Ok(()) if self.auto.scheduler.agent_waits() && !facts.stored_password => {
                Auto::Stopped(crate::auto_reconnect::stop_text(Stop::AgentWaiting))
            }
            Ok(()) => match self
                .auto
                .scheduler
                .lost_via(pane, &dest, &hop, revision, now, wall)
            {
                Ok((token, at)) => Auto::Waiting {
                    token,
                    at: crate::auto_reconnect::clock_in(at.saturating_duration_since(now)),
                },
                Err(stop) => Auto::Stopped(crate::auto_reconnect::stop_text(stop)),
            },
        };
        view.update(cx, |v, cx| v.set_auto(auto, cx));
        self.auto_arm(cx);
    }

    /// An automatic try came up (signed in, shell open): the scheduler counts it, and the pane, which holds its
    /// input, stays out of multi-input (Fable M2: it never joins by itself).
    pub(super) fn auto_up(
        &mut self,
        view: &Entity<TerminalView>,
        token: u64,
        cx: &mut Context<Self>,
    ) {
        let pane = view.entity_id().as_u64();
        self.auto_observe_sleep(cx);
        let outcome = self.auto.scheduler.attempt_ended(
            pane,
            token,
            myxterm_auto_reconnect::Attempt::Up,
            Instant::now(),
            SystemTime::now(),
        );
        self.auto_apply(outcome, pane, cx);
        self.refresh_members_of(view, cx);
        self.auto_refresh_waiting(cx);
        self.auto_arm(cx);
    }

    /// The user stopped or acknowledged in the pane, or pressed a bar action: a pane no longer waiting leaves the
    /// scheduler (a try already running is then ignored when it ends).
    pub(super) fn auto_changed(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        if view.read(cx).auto().token().is_none() {
            self.auto.scheduler.stop(view.entity_id().as_u64());
        }
        self.refresh_members_of(view, cx);
        self.auto_arm(cx);
        cx.notify();
    }

    /// A person is at the pane again that came back by itself: Files as root may be asked for there (SFTP-101).
    pub(super) fn taken_back(&self, view: &Entity<TerminalView>) {
        let panes = self.tabs.iter().filter_map(|t| match t {
            Tab::Terminal(t) => Some(&t.panes),
            _ => None,
        });
        if let Some(link) = (panes.flatten())
            .find(|p| p.view == *view)
            .and_then(|p| p.link.as_ref())
        {
            link.taken_back();
        }
    }

    /// What a try's end means for the panes.
    fn auto_apply(&mut self, outcome: Outcome, pane: u64, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Stale | Outcome::Up => {}
            Outcome::Again(at) => {
                if let Some((view, _)) = self.auto_pane(pane)
                    && let Some(token) = self.auto.scheduler.token_of(pane)
                {
                    let at = crate::auto_reconnect::clock_in(
                        at.saturating_duration_since(Instant::now()),
                    );
                    view.update(cx, |v, cx| v.set_auto(Auto::Waiting { token, at }, cx));
                }
            }
            Outcome::Stopped(list) => {
                for (p, why) in list {
                    if let Some((view, _)) = self.auto_pane(p) {
                        let text = crate::auto_reconnect::stop_text(why);
                        // A sibling's try that is running ends too (Fable code review 1).
                        view.update(cx, |v, cx| v.stop_auto_with(Auto::Stopped(text), cx));
                    }
                }
            }
        }
    }

    /// Arms the one timer for the scheduler's nearest deadline, or drops it when nothing waits.
    pub(super) fn auto_arm(&mut self, cx: &mut Context<Self>) {
        let next = self.auto.scheduler.next_deadline();
        if next == self.auto.armed_for && (next.is_none() || self.auto.timer.is_some()) {
            return;
        }
        self.auto.armed_for = next;
        self.auto.timer = next.map(|at| {
            let wait = at.saturating_duration_since(Instant::now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                // A guest controls this computer (SRV-102): nothing starts by itself, and what is due comes after that.
                while cx.update(|_| crate::share_lock::on()) {
                    cx.background_executor().timer(LATER).await;
                }
                let _ = this.update(cx, |ws, cx| {
                    ws.auto.timer = None;
                    ws.auto.armed_for = None;
                    ws.auto_fire(cx);
                });
            })
        });
    }

    /// The timer fired: start the tries that are due (re-checked first), stop the ones the scheduler stopped.
    fn auto_fire(&mut self, cx: &mut Context<Self>) {
        self.auto_observe_sleep(cx);
        self.auto_fire_at(Instant::now(), SystemTime::now(), cx);
    }

    /// [`Self::auto_fire`] at a given time (tests move the clock).
    fn auto_fire_at(&mut self, now: Instant, wall: SystemTime, cx: &mut Context<Self>) {
        let due = self.auto.scheduler.due(now, wall);
        for d in due {
            match d {
                Due::Stop { pane, why } => {
                    if let Some((view, _)) = self.auto_pane(pane) {
                        let text = crate::auto_reconnect::stop_text(why);
                        // A try that took too long is ended, not left running (Fable code review 7).
                        view.update(cx, |v, cx| v.stop_auto_with(Auto::Stopped(text), cx));
                    } else {
                        self.auto.scheduler.forget(pane);
                    }
                }
                Due::Try { pane, token } => {
                    let Some((view, _)) = self.auto_pane(pane) else {
                        self.auto.scheduler.forget(pane);
                        continue;
                    };
                    // Still down, still this pane's wait (a manual R or a close came first otherwise).
                    let still = {
                        let v = view.read(cx);
                        v.exited() && v.auto().token() == Some(token)
                    };
                    if !still {
                        self.auto.scheduler.stop(pane);
                        continue;
                    }
                    let (facts, revision, _, _) = self.auto_facts(&view, cx);
                    match self
                        .auto
                        .scheduler
                        .fire_check(pane, token, &facts, revision)
                    {
                        Err(None) => {}
                        Err(Some(why)) => {
                            let text = crate::auto_reconnect::stop_text(why);
                            view.update(cx, |v, cx| v.set_auto(Auto::Stopped(text), cx));
                        }
                        Ok(()) => self.auto_try(&view, token, cx),
                    }
                }
            }
        }
        self.auto_refresh_waiting(cx);
        self.auto_arm(cx);
    }

    /// Starts one unattended try in the pane: the pane's own reconnect, signing in with keys and the agent only.
    fn auto_try(&mut self, view: &Entity<TerminalView>, token: u64, cx: &mut Context<Self>) {
        let req = view.update(cx, |v, cx| {
            v.set_auto(Auto::Trying { token }, cx);
            v.begin_reconnect(cx)
        });
        let Some(req) = req else {
            // The pane's link would not start (it is not down any more): leave automatic mode quietly.
            self.auto.scheduler.stop(view.entity_id().as_u64());
            view.update(cx, |v, cx| v.set_auto(Auto::Off, cx));
            return;
        };
        self.reconnect_pane_with(view, &req, true, cx);
        // A try that could not even start (the plan was refused) ends here, as the pane's exit would.
        if view.read(cx).exited() {
            let pane = view.entity_id().as_u64();
            let outcome = self.auto.scheduler.attempt_ended(
                pane,
                token,
                myxterm_auto_reconnect::Attempt::Refused,
                Instant::now(),
                SystemTime::now(),
            );
            view.update(cx, |v, cx| v.set_auto(Auto::Off, cx));
            self.auto_apply(outcome, pane, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::admin_ui_tests::local_pane;
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    /// Facts of an eligible pane (the real ones come from the saved session: auto_reconnect.rs tests).
    fn eligible_facts() -> Facts {
        Facts {
            setting_on: true,
            saved: true,
            builtin_engine: true,
            was_up: true,
            ..Facts::default()
        }
    }

    fn auto_of(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Auto {
        v.read_with(cx, |v, _| v.auto().clone())
    }

    fn timer_armed(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        ws.read_with(cx, |ws, _| ws.auto.timer.is_some())
    }

    /// A tab of two local panes with multi-input on.
    fn tab(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Entity<TerminalView>> {
        let views = ws.update_in(cx, |ws, window, cx| {
            let panes: Vec<Pane> = (0..2).map(|_| local_pane(ws, false, window, cx)).collect();
            let views: Vec<_> = panes.iter().map(|p| p.view.clone()).collect();
            let uid = next_tab_uid(cx);
            ws.push_tab(
                MAIN_STRIP,
                Tab::Terminal(TermTab::new(uid, panes, 0, Layout::Columns)),
            );
            let ti = ws.tabs.len() - 1;
            ws.activate(ti, window, cx);
            ws.toggle_broadcast(MAIN_STRIP, cx);
            views
        });
        cx.run_until_parked();
        views
    }

    #[test]
    fn automatic_reconnect_in_the_workspace() {
        in_profile("workspace::workspace_auto::tests::auto_child");
    }

    /// Issue #327 (Fable M1, M2, M10, M11, M13, S1): the whole cycle in the real workspace, with the facts and the
    /// clock given: one timer while a pane waits and none after; Esc stops; a try that can't sign in by itself
    /// stops with its reason; a pane that came back drops every key until Enter in that pane and never rejoins
    /// multi-input by itself.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by automatic_reconnect_in_the_workspace"]
    fn auto_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let v = tab(&ws, cx);

        // Off (the default): a lost link changes nothing, and no timer is armed.
        v[1].update(cx, |v, cx| v.lose_for_test(cx));
        cx.run_until_parked();
        assert_eq!(auto_of(&v[1], cx), Auto::Off);
        assert!(!timer_armed(&ws, cx));

        // On, but not eligible (a local shell): the bar says why, still no timer (M10).
        ws.update(cx, |ws, _| ws.auto_reconnect = true);
        let v2 = ws.update_in(cx, |ws, window, cx| {
            let p = local_pane(ws, false, window, cx);
            let view = p.view.clone();
            let uid = next_tab_uid(cx);
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(p, cx)));
            let _ = uid;
            view
        });
        v2.update(cx, |v, cx| v.lose_for_test(cx));
        cx.run_until_parked();
        assert!(
            matches!(auto_of(&v2, cx), Auto::Ineligible(ref why) if why.contains("not a saved session")),
            "{:?}",
            auto_of(&v2, cx)
        );
        assert!(!timer_armed(&ws, cx));

        // Eligible: waiting, with one timer; Esc on the pane stops it and the timer goes (S1).
        ws.update(cx, |ws, _| ws.auto.facts_for_test = Some(eligible_facts()));
        let lose = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            v.update(cx, |v, cx| {
                v.set_auto(Auto::Off, cx);
                v.lose_for_test(cx)
            });
            cx.run_until_parked();
        };
        lose(&v[0], cx);
        assert!(matches!(auto_of(&v[0], cx), Auto::Waiting { .. }));
        assert!(timer_armed(&ws, cx));
        v[0].update_in(cx, |v, window, cx| window.focus(&v.focus_handle(cx), cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(auto_of(&v[0], cx), Auto::Off, "Esc stops");
        assert!(!timer_armed(&ws, cx), "nothing waits: no timer");

        // A try the engine can't make with nobody there (a local shell is not the built-in engine) stops with its
        // reason, and the pane stays down for R (M9, M11).
        lose(&v[0], cx);
        let later = Instant::now() + Duration::from_secs(30);
        ws.update(cx, |ws, cx| {
            ws.auto_fire_at(later, SystemTime::now() + Duration::from_secs(30), cx)
        });
        cx.run_until_parked();
        assert!(
            matches!(auto_of(&v[0], cx), Auto::Stopped(ref why) if why.contains("can't sign in by itself")),
            "{:?}",
            auto_of(&v[0], cx)
        );
        assert!(v[0].read_with(cx, |v, _| v.exited()));
        assert!(!timer_armed(&ws, cx));

        // The computer slept past the deadline: stopped, nothing started (M12).
        lose(&v[0], cx);
        ws.update(cx, |ws, cx| {
            ws.auto_fire_at(later, SystemTime::now() + Duration::from_secs(600), cx)
        });
        cx.run_until_parked();
        assert!(
            matches!(auto_of(&v[0], cx), Auto::Stopped(ref why) if why.contains("slept")),
            "{:?}",
            auto_of(&v[0], cx)
        );

        // It came back by itself: every key is dropped, typed here or mirrored from the other pane, until Enter in
        // this pane; then it types again but stays out of multi-input until the user puts it back (M1, M2).
        lose(&v[0], cx);
        let token = auto_of(&v[0], cx).token().expect("waiting");
        v[0].update(cx, |v, cx| v.try_for_test(token, cx));
        ws.update(cx, |ws, _| {
            let _ = ws
                .auto
                .scheduler
                .due(later, SystemTime::now() + Duration::from_secs(30));
        });
        v[0].update(cx, |v, cx| v.auto_up_for_test(cx));
        cx.run_until_parked();
        assert!(matches!(auto_of(&v[0], cx), Auto::Held { .. }));
        assert!(
            cx.debug_bounds("auto-held-bar").is_some(),
            "the notice is drawn"
        );
        v[1].update(cx, |v, cx| v.type_for_test(b"reboot\r", cx));
        cx.run_until_parked();
        assert!(
            v[0].read_with(cx, |v, _| v.mirrored_for_test().is_empty()),
            "nothing mirrored reaches it"
        );
        v[0].update(cx, |v, cx| v.type_for_test(b"x", cx));
        assert!(
            matches!(auto_of(&v[0], cx), Auto::Held { .. }),
            "a key is not Enter"
        );
        // Fable code review S9: an Enter right after other keys (typed into the old shell) does not acknowledge.
        v[0].update(cx, |v, cx| v.type_for_test(b"\r", cx));
        cx.run_until_parked();
        assert!(
            matches!(auto_of(&v[0], cx), Auto::Held { .. }),
            "an Enter within a second of a dropped key is dropped too"
        );
        v[0].update(cx, |v, _| v.age_hold_for_test());
        let back = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = back.clone();
        let _heard = cx.update(|_, cx| {
            cx.subscribe(&v[0], move |_, e: &TerminalEvent, _| {
                seen.set(seen.get() + usize::from(matches!(e, TerminalEvent::TakenBack)))
            })
        });
        v[0].update(cx, |v, cx| v.type_for_test(b"\r", cx));
        cx.run_until_parked();
        assert_eq!(
            auto_of(&v[0], cx),
            Auto::Off,
            "Enter after a quiet second acknowledges"
        );
        assert_eq!(back.get(), 1, "the connection is told");
        assert!(!v[0].read_with(cx, |v, _| v.unattended_for_test()));
        v[1].update(cx, |v, cx| v.type_for_test(b"ls", cx));
        cx.run_until_parked();
        assert!(
            v[0].read_with(cx, |v, _| v.mirrored_for_test().is_empty()),
            "it does not rejoin multi-input by itself"
        );
        let _ = Modifiers::none();

        // Fable code review 1: a sibling's sign-in failure stops this pane while its try runs. Keys typed during
        // the try reach nothing; the stop ends its session at once (not only relabels it), so a "signed in" that
        // arrives after it is for a dead session; the pane stays stopped with the reason, its end not a try's.
        lose(&v[1], cx);
        let token = auto_of(&v[1], cx).token().expect("waiting");
        v[1].update(cx, |v, cx| v.try_for_test(token, cx));
        let before = v[1].read_with(cx, |v, _| v.written_for_test().len());
        v[1].update(cx, |v, cx| v.type_for_test(b"rm -rf /tmp/x\r", cx));
        assert_eq!(
            v[1].read_with(cx, |v, _| v.written_for_test().len()),
            before,
            "keys typed during the try reach nothing"
        );
        let pane = v[1].entity_id().as_u64();
        ws.update(cx, |ws, cx| {
            ws.auto_apply(
                Outcome::Stopped(vec![(
                    pane,
                    Stop::Sibling(myxterm_auto_reconnect::Attempt::AuthFailed),
                )]),
                pane,
                cx,
            )
        });
        assert!(
            v[1].read_with(cx, |v, _| v.exited() && v.auto_aborted()),
            "its session was ended at once"
        );
        v[1].update(cx, |v, cx| v.auto_up_for_test(cx));
        cx.run_until_parked();
        assert!(
            matches!(auto_of(&v[1], cx), Auto::Stopped(ref why) if why.contains("Press R")),
            "a late \"signed in\" doesn't make it held or up: {:?}",
            auto_of(&v[1], cx)
        );
        assert!(!ws.read_with(cx, |ws, _| ws.auto.scheduler.is_waiting(pane)));
        assert!(!v[1].read_with(cx, |v, _| v.unattended_for_test()));

        // Fable code review 7: a closed pane leaves the scheduler (its slot and its timer).
        lose(&v[0], cx);
        let pane0 = v[0].entity_id().as_u64();
        assert!(ws.read_with(cx, |ws, _| ws.auto.scheduler.is_waiting(pane0)));
        ws.update(cx, |ws, cx| ws.auto_released(pane0, cx));
        assert!(!ws.read_with(cx, |ws, _| ws.auto.scheduler.is_waiting(pane0)));
    }

    #[test]
    fn the_note_of_a_live_pane_reconnects_it() {
        in_profile("workspace::workspace_auto::tests::note_child");
    }

    /// SSH-018 (gate R2, M3): "Reconnect" on the note of a pane that came back by itself. One press for an ordinary
    /// pane; PROD is asked first and nothing ends before the answer; a pane beside it is never ended along.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_note_of_a_live_pane_reconnects_it"]
    fn note_child(cx: &mut TestAppContext) {
        // The shells and the connection attempt read on threads of their own.
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        ws.update(cx, |ws, _| {
            ws.detached.push(Entry {
                id: "live".into(),
                environment: Some("prod".into()),
                ..Entry::default()
            })
        });
        let open_tab = |panes: usize, prod: bool, cx: &mut VisualTestContext| {
            let views = ws.update_in(cx, |ws, window, cx| {
                let panes: Vec<Pane> = (0..panes)
                    .map(|_| {
                        let mut p = local_pane(ws, false, window, cx);
                        if prod {
                            p.session = Some("live".into());
                        }
                        // Nobody listens there: a connection attempt ends at once and leaves this computer never.
                        let host = Identity::Telnet {
                            host: "127.0.0.1".into(),
                            port: 9,
                            via: None,
                        };
                        p.view.update(cx, |v, cx| {
                            v.identity_for_test(host);
                            v.rebind_safety(prod, prod.then(|| "prod".into()), cx);
                        });
                        p
                    })
                    .collect();
                let views: Vec<_> = panes.iter().map(|p| p.view.clone()).collect();
                let uid = next_tab_uid(cx);
                ws.push_tab(
                    MAIN_STRIP,
                    Tab::Terminal(TermTab::new(uid, panes, 0, Layout::Columns)),
                );
                ws.activate(ws.tabs.len() - 1, window, cx);
                views
            });
            cx.run_until_parked();
            views
        };
        let press = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            v.update_in(cx, |v, window, cx| {
                v.press_reconnect_note_for_test(window, cx)
            });
            cx.run_until_parked();
        };
        let tries = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            v.read_with(cx, |v, _| (v.exited(), v.link().attempts()))
        };

        let two = open_tab(2, false, cx);
        press(&two[0], cx);
        assert_eq!(
            (tries(&two[0], cx), tries(&two[1], cx)),
            ((false, 0), (false, 0))
        );
        assert!(ws.read_with(cx, |ws, _| {
            ws.banner.as_ref().is_some_and(|b| b.contains("other live"))
        }));

        let prod = open_tab(1, true, cx);
        press(&prod[0], cx);
        assert_eq!(tries(&prod[0], cx), (false, 0), "asked first");
        ws.update_in(cx, |ws, window, cx| {
            assert!(ws.pending_disconnect);
            ws.confirm_pending(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(tries(&prod[0], cx), (true, 0), "its bar waits for the user");

        let one = open_tab(1, false, cx);
        press(&one[0], cx);
        assert_eq!(one[0].read_with(cx, |v, _| v.link().attempts()), 1);
        assert!(!ws.read_with(cx, |ws, _| ws.pending_disconnect));

        // BUG-268: where the Disconnect asks first (here made to, as an open Files panel does), agreeing connects again.
        let ask = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            let bind = |id: Option<&str>, cx: &mut VisualTestContext| {
                ws.update(cx, |ws, _| {
                    if let Some(Tab::Terminal(t)) = ws.tabs.iter_mut().last() {
                        t.panes[0].session = id.map(Into::into);
                    }
                })
            };
            bind(Some("live"), cx);
            press(v, cx);
            bind(None, cx);
            assert!(ws.read_with(cx, |ws, _| ws.pending_disconnect));
        };
        let shared = open_tab(1, false, cx);
        ask(&shared[0], cx);
        ws.update_in(cx, |ws, window, cx| ws.confirm_pending(window, cx));
        cx.run_until_parked();
        assert_eq!(shared[0].read_with(cx, |v, _| v.link().attempts()), 1);
        // Cancel: nothing ends, and a later plain Disconnect stays a Disconnect.
        let kept = open_tab(1, false, cx);
        ask(&kept[0], cx);
        ws.update(cx, |ws, _| {
            ws.drop_pending_close();
            assert!(ws.reconnect_after.is_none());
        });
        assert_eq!(tries(&kept[0], cx), (false, 0));
        ws.update(cx, |ws, cx| ws.disconnect_now(ws.tabs.len() - 1, cx));
        cx.run_until_parked();
        assert_eq!(tries(&kept[0], cx), (true, 0));
    }
}
