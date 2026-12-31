//! Issue #342 step 1 (TAB_DETACH_342 §7.1–7.2, Fable review M3): a split pane moves out into its own tab, and a
//! terminal tab joins another tab's split, inside one window. Nothing reconnects: the same `Pane` (its terminal view,
//! session, Files connection and engine link) changes tab. Commands only; drag comes with the window work.
//!
//! Multi-input (Fable M3): a pane that leaves stops receiving; a joined pane arrives out of the target tab's
//! multi-input (`Why::Joined`, through `insert_pane`, which never makes a member), so another live session never gets
//! typing the user turned on for a different set of hosts. The user includes it by the usual include press.

use super::*;
use myxterm_l10n::tr;

/// Why a move can't happen now (greyed in the menu, shown as a banner from the palette).
pub(crate) fn busy_reason() -> &'static str {
    tr!("Finish the open close dialog or tab rename first")
}

/// "A tab holds at most 16 panes" for a join that would pass [`MAX_PANES`].
pub(crate) fn too_many_panes() -> &'static str {
    tr!("Not enough room: a tab holds at most 16 panes")
}

/// The toast after panes joined a tab whose multi-input is on (Fable M3): they don't receive until included.
pub(crate) fn joined_out() -> &'static str {
    tr!("The joined panes don't receive multi-input until you include them.")
}

/// Whether a join of `src` panes into a tab holding `dst` fits (never a partial join).
pub(crate) fn join_fits(dst: usize, src: usize) -> bool {
    dst + src <= MAX_PANES
}

/// Why a pane open in another tab doesn't move into a new split tab ("Move them here", MULTI_HOST_SPLIT.md §2.3 and
/// §3a step 8). When the user connects the tab, that session gets a second connection instead and the result line
/// says which one and why; a queued connect in the background waits for the user instead when the reason may pass
/// ([`Refusal::passes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// R3: the session is open only in a tab that isn't connected.
    NotConnected,
    /// Its panes have ended (nothing live to move).
    Ended,
    /// R5: a close sheet, a tab rename or a split drag is open (each names tabs and panes by place).
    Busy,
    /// R6: its tab holds a place in the bulk connect: moving a pane out would free the place before its sign-in is
    /// answered.
    Queued,
    /// The move would run in the background (a queued connect) and the pane is in the tab on screen: a background
    /// event never changes what the user is looking at or where the keyboard is (§4.3).
    OnScreen,
    /// It was closed meanwhile.
    Gone,
}

impl Refusal {
    /// The reason may pass by itself (a dialog closes, a sign-in ends, the user looks elsewhere): a queued connect in
    /// the background then leaves the tab waiting for the user's Connect instead of dialling the second connection
    /// they declined (Fable MTH S1).
    pub(crate) fn passes(self) -> bool {
        matches!(self, Self::Busy | Self::Queued | Self::OnScreen)
    }

    /// The result line for session `name`, one whole sentence per reason (Fable MTH S9).
    pub(crate) fn sentence(self, name: &str) -> String {
        match self {
            Self::NotConnected => tr!(
                "{name} got a second connection: its tab wasn't connected.",
                name = name
            ),
            Self::Ended => tr!(
                "{name} got a second connection: its session there had ended.",
                name = name
            ),
            Self::Busy => tr!(
                "{name} got a second connection: a dialog was open.",
                name = name
            ),
            Self::Queued => tr!(
                "{name} got a second connection: its tab was still signing in with the others.",
                name = name
            ),
            Self::OnScreen => tr!(
                "{name} got a second connection: it was in the tab on screen.",
                name = name
            ),
            Self::Gone => tr!(
                "{name} got a second connection: it was closed meanwhile.",
                name = name
            ),
        }
    }
}

/// What a move of one pane depends on, read at the moment it runs (§2.3 step 1).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MoveFacts {
    /// The pane is still in a terminal tab.
    pub found: bool,
    /// Its connection is up (not ended).
    pub live: bool,
    /// [`Workspace::move_blocked`] says no.
    pub busy: bool,
    /// Its tab holds a place in the bulk-connect queue.
    pub queued: bool,
    /// Its tab is the one on screen.
    pub on_screen: bool,
    /// No act of the user's runs the move: a queued connect.
    pub background: bool,
}

/// The pure check of a move: `Ok` moves the pane as it is; `Err` gives that session a second connection.
pub(crate) fn check(f: MoveFacts) -> Result<(), Refusal> {
    if !f.found {
        Err(Refusal::Gone)
    } else if !f.live {
        Err(Refusal::Ended)
    } else if f.busy {
        Err(Refusal::Busy)
    } else if f.queued {
        Err(Refusal::Queued)
    } else if f.background && f.on_screen {
        Err(Refusal::OnScreen)
    } else {
        Ok(())
    }
}

/// Where joined panes go (a tab dropped on a pane, issue #213): their first index, and the arrangement of two panes.
#[derive(Clone, Copy)]
pub(crate) struct JoinPlace {
    pub at: usize,
    pub layout: Layout,
}

impl Workspace {
    /// A move is refused while a close sheet, a Disconnect sheet, a tab rename or a split drag is in progress: each
    /// of them names tabs or panes by place or key, and a move under them would change what they act on.
    pub(super) fn move_blocked(&self) -> Option<&'static str> {
        (self.pending_close.is_some()
            || self.pending_pane.is_some()
            || self.renaming.is_some()
            || self.split_drag.is_some())
        .then(busy_reason)
    }

    /// The other terminal tabs a terminal tab with `key` can join, in strip order: (key, label, whether it fits).
    pub(super) fn join_targets(
        &self,
        key: u64,
        cx: &App,
    ) -> Vec<(u64, String, Result<(), &'static str>)> {
        let Some(si) = self.tab_index(key) else {
            return Vec::new();
        };
        let Tab::Terminal(src) = &self.tabs[si] else {
            return Vec::new();
        };
        if self.is_tmux(si, cx) {
            return Vec::new();
        }
        let n = src.panes.len();
        // Joins stay within one window (issue #342 step 2b: a pane changes window only with its tab).
        self.tabs[self.strip_range(self.strip_of(si))]
            .iter()
            .filter_map(|t| match t {
                Tab::Terminal(dst) if dst.uid != key && dst.tmux.is_none() => Some((
                    dst.uid,
                    self.tab_label(t, cx),
                    if join_fits(dst.panes.len(), n) {
                        Ok(())
                    } else {
                        Err(too_many_panes())
                    },
                )),
                _ => None,
            })
            .collect()
    }

    /// Takes pane `pi` out of terminal tab `ti` (which keeps at least one pane): its space goes to its neighbour,
    /// multi-input ends below two panes. Nothing is ended or disconnected: the caller decides what happens to the
    /// pane (closing it drops it; a move puts it in another tab). The one place a pane leaves a tab.
    pub(super) fn remove_pane(
        &mut self,
        ti: usize,
        pi: usize,
        cx: &mut Context<Self>,
    ) -> Option<Pane> {
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return None;
        };
        if t.panes.len() < 2 || pi >= t.panes.len() {
            return None;
        }
        t.fit_splits();
        let pane = t.panes.remove(pi);
        let (cols, n) = (t.cols(), t.panes.len());
        // Its space goes to its neighbour (side by side or stacked); a grid reflows to equal shares.
        t.splits.remove(pi, cols, n);
        // The keyboard stays with the pane that had it (§4.3, Fable MTH M1): a pane before it leaving shifts its
        // index. Without this the tab's keyboard went to the next host (BUG-202).
        if pi < t.focused {
            t.focused -= 1;
        }
        t.focused = t.focused.min(t.panes.len() - 1);
        t.broadcast = multi_input::after_leave(n, t.broadcast);
        if t.broadcast == Broadcast::Off {
            for p in &mut t.panes {
                p.member = Member::IDLE;
            }
        }
        // The tab's panes changed: a two-step include armed before this no longer confirms.
        self.disarm(cx);
        // One pane left: multi-input ended, and the staying pane is no longer a member.
        self.sync_member_flags(ti, cx);
        Some(pane)
    }

    /// Where terminal view `id` is: (tab index, pane index).
    pub(super) fn pane_at(&self, id: gpui::EntityId) -> Option<(usize, usize)> {
        self.tabs.iter().enumerate().find_map(|(ti, t)| match t {
            Tab::Terminal(tt) => tt
                .panes
                .iter()
                .position(|p| p.view.entity_id() == id)
                .map(|pi| (ti, pi)),
            _ => None,
        })
    }

    /// The pane of saved session `id` that "Move them here" would take (§3a step 8): the first one in tab order whose
    /// connection is up. `None`: the session isn't open anywhere. `Err`: it is open, but only in a tab waiting for
    /// Connect or in panes that have ended, so it gets a second connection.
    pub(super) fn movable_pane(
        &self,
        id: &str,
        cx: &App,
    ) -> Option<Result<gpui::EntityId, Refusal>> {
        let (mut ended, mut cold) = (false, false);
        let entry = self.entry_by_id(id);
        for t in &self.tabs {
            match t {
                Tab::Terminal(tt) => {
                    let mine = |p: &&Pane| self.shows_session(p, id, entry, cx);
                    for p in tt.panes.iter().filter(mine) {
                        if !p.view.read(cx).link().is_down() {
                            return Some(Ok(p.view.entity_id()));
                        }
                        ended = true;
                    }
                }
                Tab::Cold(c) if c.has_session(id) => cold = true,
                _ => {}
            }
        }
        if ended {
            Some(Err(Refusal::Ended))
        } else {
            cold.then_some(Err(Refusal::NotConnected))
        }
    }

    /// Whether pane `id` may move now (§2.3 step 1: at execution time, not when it was asked). `background`: a queued
    /// connect runs the move, not an act of the user's.
    pub(super) fn move_check(
        &self,
        id: gpui::EntityId,
        background: bool,
        cx: &App,
    ) -> Result<(), Refusal> {
        // R5. In the background also any sheet, menu or the palette: they name tabs by place, and a move can retire a
        // tab under them (Fable MTH S8). The cost is only that the tab waits for the user's Connect.
        let busy = self.move_blocked().is_some()
            || (background
                && (self.tree.confirm.is_some() || self.palette.is_some() || self.menu.is_some()));
        let mut facts = MoveFacts {
            busy,
            background,
            ..MoveFacts::default()
        };
        if let Some((ti, pi)) = self.pane_at(id)
            && let Some(Tab::Terminal(t)) = self.tabs.get(ti)
        {
            facts.found = true;
            facts.live = !t.panes[pi].view.read(cx).link().is_down();
            facts.queued = self.wsp.queue.holds(t.uid);
            facts.on_screen = self.is_shown(ti);
        }
        check(facts)
    }

    /// Takes pane `id` out of its tab for a move (§2.3 step 3): nothing ends, nothing disconnects, and it leaves
    /// multi-input. A tab left with no pane is retired the way [`Self::join_tab_into`] retires its source: removed and
    /// forgotten, never closed (so "Reopen closed tab" can't open a second connection to it). Its window's strip keeps
    /// pointing at the same tab. The caller checked the move ([`Self::move_check`]) in this same update.
    pub(super) fn take_pane(&mut self, id: gpui::EntityId, cx: &mut Context<Self>) -> Option<Pane> {
        let (ti, pi) = self.pane_at(id)?;
        let only = matches!(self.tabs.get(ti), Some(Tab::Terminal(t)) if t.panes.len() == 1);
        let mut pane = if only {
            // Issue #342: the tab leaves its own window's strip; that strip keeps pointing at the same tab.
            let s = self.strip_of(ti);
            let pos = self.active_pos(s);
            let Tab::Terminal(t) = self.remove_tab(ti) else {
                return None;
            };
            // `forget_tab` also drops the tab from the bulk-connect queue: safe only because R6 refused a tab that
            // holds a place ([`Self::move_check`]). The retired tab's custom name goes with it.
            self.forget_tab(t.uid);
            if pos > ti - self.strip_start(s) {
                self.set_active_pos(s, pos - 1);
            }
            // An include armed in the retired tab no longer confirms.
            self.disarm(cx);
            t.panes.into_iter().next()?
        } else {
            self.remove_pane(ti, pi, cx)?
        };
        // It arrives in a tab whose multi-input is off or only Ready: it receives nothing (Fable M3).
        pane.member = Member::IDLE;
        Some(pane)
    }

    /// "Move pane to new tab": the focused pane of terminal tab `ti` becomes a tab of its own, right after it.
    pub(super) fn pane_to_new_tab(
        &mut self,
        ti: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.move_blocked() {
            self.banner = Some(why.to_owned());
            cx.notify();
            return;
        }
        let Some(view) = (match self.tabs.get(ti) {
            Some(Tab::Terminal(t)) => t
                .panes
                .get(t.focused.min(t.panes.len().saturating_sub(1)))
                .map(|p| p.view.clone()),
            _ => None,
        }) else {
            return;
        };
        self.move_pane_out(&view, window, cx);
    }

    /// Moves the pane that shows `view` out of its split into a tab of its own; the only pane of a tab stays.
    pub(super) fn move_pane_out(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.move_blocked() {
            self.banner = Some(why.to_owned());
            cx.notify();
            return;
        }
        let Some((ti, pi)) = self.tabs.iter().enumerate().find_map(|(ti, t)| match t {
            Tab::Terminal(t) if t.panes.len() > 1 => {
                Some((ti, t.panes.iter().position(|p| &p.view == view)?))
            }
            _ => None,
        }) else {
            return;
        };
        if self.is_tmux(ti, cx) {
            return self.tmux_refuses(cx);
        }
        let Some(mut pane) = self.remove_pane(ti, pi, cx) else {
            return;
        };
        // The moved pane leaves multi-input (Fable M3): its new tab's is off, so it receives nothing.
        pane.member = Member::IDLE;
        let tab = TermTab::single(pane, cx);
        let at = self.insert_tab(self.strip_of(ti), ti + 1, Tab::Terminal(tab));
        self.sync_member_flags(at, cx);
        self.activate(at, window, cx);
        self.tabs_changed(cx);
        cx.notify();
    }

    /// "Join into": every pane of terminal tab `src` goes into terminal tab `dst`'s split, after its focused pane, and
    /// `src` goes away (nothing closes: it isn't remembered as a closed tab). All panes or none.
    pub(super) fn join_tab_into(
        &mut self,
        src: u64,
        dst: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.join_tab_at(src, dst, None, window, cx)
    }

    /// [`Self::join_tab_into`] at `place`; `None`: after the focused pane, side by side.
    pub(super) fn join_tab_at(
        &mut self,
        src: u64,
        dst: u64,
        place: Option<JoinPlace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.move_blocked() {
            self.banner = Some(why.to_owned());
            cx.notify();
            return;
        }
        let (Some(si), Some(di)) = (self.tab_index(src), self.tab_index(dst)) else {
            return;
        };
        let (Some(Tab::Terminal(s)), Some(Tab::Terminal(d))) =
            (self.tabs.get(si), self.tabs.get(di))
        else {
            return;
        };
        if si == di || self.strip_of(si) != self.strip_of(di) {
            return;
        }
        if self.is_tmux(si, cx) || self.is_tmux(di, cx) {
            return self.tmux_refuses(cx);
        }
        if !join_fits(d.panes.len(), s.panes.len()) {
            self.banner = Some(too_many_panes().to_owned());
            cx.notify();
            return;
        }
        // Fable M3: another live session joining a tab with multi-input on must not get typing meant for others.
        let on = d.broadcast != Broadcast::Off;
        let ss = self.strip_of(si);
        let pos = self.active_pos(ss);
        let Tab::Terminal(moved) = self.remove_tab(si) else {
            return;
        };
        self.forget_tab(src);
        let di = if si < di { di - 1 } else { di };
        if pos > si - self.strip_start(ss) {
            self.set_active_pos(ss, pos - 1);
        }
        let first = match self.tabs.get(di) {
            Some(Tab::Terminal(d)) => match place {
                Some(p) => p.at.min(d.panes.len()),
                None => d.focused.min(d.panes.len() - 1) + 1,
            },
            _ => return,
        };
        let layout =
            (moved.panes.len() == 1).then_some(place.map_or(Layout::Columns, |p| p.layout));
        for (at, pane) in (first..).zip(moved.panes) {
            // `insert_pane` makes it a non-member; it is marked as joined so the strip says why.
            self.insert_pane(di, at, pane, layout, cx);
            if let Some(Tab::Terminal(d)) = self.tabs.get_mut(di)
                && let Some(p) = d.panes.get_mut(at)
            {
                p.member = Member::out(Why::Joined);
            }
        }
        if let Some(Tab::Terminal(d)) = self.tabs.get_mut(di) {
            d.focused = first.min(d.panes.len() - 1);
        }
        self.sync_member_flags(di, cx);
        if on {
            self.info = Some(joined_out().to_owned());
        }
        self.activate(di, window, cx);
        self.queue_event(window, cx);
        self.tabs_changed(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §2.3 R3/R5/R6 and the background rule: each fact refuses on its own; a pane that passes moves as it is.
    #[test]
    fn a_move_is_refused_for_each_reason_on_its_own() {
        let ok = MoveFacts {
            found: true,
            live: true,
            ..MoveFacts::default()
        };
        assert_eq!(check(ok), Ok(()));
        assert_eq!(
            check(MoveFacts {
                on_screen: true,
                ..ok
            }),
            Ok(()),
            "the user's own act may move a pane of the tab on screen"
        );
        let cases = [
            (MoveFacts { found: false, ..ok }, Refusal::Gone),
            (MoveFacts { live: false, ..ok }, Refusal::Ended),
            (MoveFacts { busy: true, ..ok }, Refusal::Busy),
            (MoveFacts { queued: true, ..ok }, Refusal::Queued),
            (
                MoveFacts {
                    background: true,
                    on_screen: true,
                    ..ok
                },
                Refusal::OnScreen,
            ),
        ];
        for (facts, why) in cases {
            assert_eq!(check(facts), Err(why), "{facts:?}");
            assert!(
                why.sentence("db-1")
                    .starts_with("db-1 got a second connection: ")
            );
        }
        // Only a reason that can pass by itself makes a background connect wait for the user (Fable MTH S1).
        assert!(Refusal::OnScreen.passes() && Refusal::Busy.passes() && Refusal::Queued.passes());
        assert!(
            !Refusal::Gone.passes() && !Refusal::Ended.passes() && !Refusal::NotConnected.passes()
        );
    }

    #[test]
    fn a_join_takes_all_panes_or_none() {
        assert!(join_fits(1, 1));
        assert!(join_fits(8, 8));
        assert!(!join_fits(8, 9));
        assert!(!join_fits(16, 1));
        assert!(too_many_panes().contains(&MAX_PANES.to_string()));
    }

    /// One path out of a tab: closing a pane goes through `remove_pane`, so a close and a move leave the source tab
    /// the same way (splits, focus, multi-input).
    #[test]
    fn closing_a_pane_and_moving_it_share_one_path() {
        let src = include_str!("workspace.rs");
        let body = src
            .split("fn close_pane_of(")
            .nth(1)
            .and_then(|s| s.split("\n    fn ").next())
            .expect("fn close_pane_of");
        assert!(
            body.contains("drop(self.remove_pane(ti, pi, cx))"),
            "{body}"
        );
        assert!(!body.contains("t.panes.remove("), "{body}");
        let me = include_str!("pane_move.rs");
        let code = me.split("#[cfg(test)]").next().expect("code");
        assert_eq!(
            code.matches(".panes.remove(").count(),
            1,
            "remove_pane only"
        );
    }

    /// Fable M3: a join never enrols a session in multi-input; a moved-out pane never keeps mirroring.
    #[test]
    fn moves_never_leave_multi_input_on() {
        let me = include_str!("pane_move.rs");
        let join = me
            .split("fn join_tab_at(")
            .nth(1)
            .and_then(|s| s.split("\n    pub(super) fn ").next())
            .expect("fn join_tab_at");
        assert!(join.contains("self.insert_pane(di, at, pane, layout, cx)"));
        assert!(join.contains("p.member = Member::out(Why::Joined);"));
        assert!(!join.contains("is_in") && !join.contains("included"));
        let out = me
            .split("fn move_pane_out(")
            .nth(1)
            .and_then(|s| s.split("\n    pub(super) fn ").next())
            .expect("fn move_pane_out");
        assert!(out.contains("pane.member = Member::IDLE;"));
    }
}
