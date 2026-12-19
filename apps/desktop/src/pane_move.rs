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

/// "A tab holds at most 9 panes" for a join that would pass [`MAX_PANES`].
pub(crate) fn too_many_panes() -> &'static str {
    tr!("Not enough room: a tab holds at most 9 panes")
}

/// The toast after panes joined a tab whose multi-input is on (Fable M3): they don't receive until included.
pub(crate) fn joined_out() -> &'static str {
    tr!("The joined panes don't receive multi-input until you include them.")
}

/// Whether a join of `src` panes into a tab holding `dst` fits (never a partial join).
pub(crate) fn join_fits(dst: usize, src: usize) -> bool {
    dst + src <= MAX_PANES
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
        let n = src.panes.len();
        // Joins stay within one window (issue #342 step 2b: a pane changes window only with its tab).
        self.tabs[self.strip_range(self.strip_of(si))]
            .iter()
            .filter_map(|t| match t {
                Tab::Terminal(dst) if dst.uid != key => Some((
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
        let Some(pi) = (match self.tabs.get(ti) {
            Some(Tab::Terminal(t)) if t.panes.len() > 1 => Some(t.focused.min(t.panes.len() - 1)),
            _ => None,
        }) else {
            return;
        };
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
            Some(Tab::Terminal(d)) => d.focused.min(d.panes.len() - 1) + 1,
            _ => return,
        };
        let layout = (moved.panes.len() == 1).then_some(Layout::Columns);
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

    #[test]
    fn a_join_takes_all_panes_or_none() {
        assert!(join_fits(1, 1));
        assert!(join_fits(4, 5));
        assert!(!join_fits(5, 5));
        assert!(!join_fits(9, 1));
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
            .split("fn join_tab_into(")
            .nth(1)
            .and_then(|s| s.split("\n    pub(super) fn ").next())
            .expect("fn join_tab_into");
        assert!(join.contains("self.insert_pane(di, at, pane, layout, cx)"));
        assert!(join.contains("p.member = Member::out(Why::Joined);"));
        assert!(!join.contains("is_in") && !join.contains("included"));
        let out = me
            .split("fn pane_to_new_tab(")
            .nth(1)
            .and_then(|s| s.split("\n    pub(super) fn ").next())
            .expect("fn pane_to_new_tab");
        assert!(out.contains("pane.member = Member::IDLE;"));
    }
}
