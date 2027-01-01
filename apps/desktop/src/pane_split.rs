//! Resizable splits and the identity strip's pane actions (APP_REVIEW_R1 #4, #5).
//!
//! Every divider between panes is a 1 px line that is itself grabbable, with 4 px grab zones on each side (at the
//! edges of the two panes beside it, drawn after and above their terminals): 9 px in all, so a press within 4 px of
//! the line always resizes and never reaches a terminal. Dragging moves the shares in [`crate::splits`]; the tab's terminals hold their
//! grid size until the drag settles, so the PTY or SSH channel gets one window change per drag. The keyboard moves
//! the focused pane's divider in 5 % steps. Split and close from the strip run the same paths as the shortcuts:
//! a live pane still gets the close sheet, and a PROD pane never joins multi-input without being included.

use super::*;
use crate::splits::{self, Axis, Dir};
use gpui::{CursorStyle, DragMoveEvent, MouseUpEvent, canvas};
use myxterm_l10n::tr;

/// A divider being dragged: its tab (by uid, so closing other tabs can't redirect it) and which divider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SplitHandle {
    tab: u64,
    axis: Axis,
    /// The row whose panes a column divider separates (unused for row dividers).
    row: usize,
    divider: usize,
}

/// The drag in progress, once the pointer has moved past GPUI's drag threshold.
pub(crate) struct SplitDrag {
    handle: SplitHandle,
    /// Some pane was already narrower than 80 columns when the drag began (no note then).
    narrow_before: bool,
}

/// Which sides of a pane have a divider.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

/// Grab zone widths on each side of the 1 px divider: 4 + 1 + 4 = 9 px, for columns and rows alike. Below a row
/// divider the zone covers the top 2 px of the lower strip's 20 px buttons (they stay 18 px tall to click).
const ZONE_SIDE: f32 = 4.0;
const ZONE_ABOVE: f32 = 4.0;
const ZONE_BELOW: f32 = 4.0;

fn narrow_note() -> &'static str {
    tr!("A pane is now narrower than 80 columns: wide output (tables, show commands) may wrap.")
}

/// Keys for the keyboard resize, for tooltips. Off macOS there are none (BUG-048): "Move divider …" is in the palette.
/// Changed ones have no short form: the palette and the menus show those.
fn resize_caps() -> &'static [&'static str] {
    let map = crate::keybinds::current();
    let changed = [
        "divider-left",
        "divider-right",
        "divider-up",
        "divider-down",
    ]
    .iter()
    .any(|id| map.changed(id));
    if changed {
        return &[];
    }
    crate::platform::keys(&["⌃", "⌘", "←→↑↓"], &[])
}

/// The drag preview: nothing (the divider itself moves).
pub(super) struct NoPreview;

impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// What the divider elements call back into: the workspace, or a test harness with the same element tree.
pub(crate) trait SplitHost: Sized + 'static {
    /// The pointer moved during a divider drag (`ev.bounds` is the pane grid).
    fn split_drag_moved(&mut self, ev: &DragMoveEvent<SplitHandle>, cx: &mut Context<Self>);
    /// Any mouse up: ends a divider drag if one is running; returns whether one was.
    fn split_drag_settled(&mut self, cx: &mut Context<Self>) -> bool;
    /// Double-click on a divider of tab `tab`.
    fn split_equalize(&mut self, tab: u64, cx: &mut Context<Self>);
}

/// Makes `d` a grab surface for divider `h`: resize cursor, drag, double-click for equal sizes. It blocks the mouse
/// for everything under it (the terminals), so a press there can never start a text selection.
fn grab<V: SplitHost>(
    d: gpui::Stateful<gpui::Div>,
    h: SplitHandle,
    cx: &mut Context<V>,
) -> gpui::Stateful<gpui::Div> {
    d.occlude()
        .cursor(match h.axis {
            Axis::Cols => CursorStyle::ResizeLeftRight,
            Axis::Rows => CursorStyle::ResizeUpDown,
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v: &mut V, ev: &MouseDownEvent, _, cx| {
                if ev.click_count >= 2 {
                    v.split_equalize(h.tab, cx);
                }
            }),
        )
        .on_drag(h, |_, _, _, cx| cx.new(|_| NoPreview))
        .tooltip(crate::files_panel::tip(
            tr!("Drag to resize · double-click for equal sizes"),
            resize_caps(),
        ))
}

/// One half-zone inside a pane, at the edge beside divider `h`.
fn zone<V: SplitHost>(
    id: &'static str,
    i: usize,
    h: SplitHandle,
    cx: &mut Context<V>,
) -> gpui::Stateful<gpui::Div> {
    grab(div().id((id, i)).absolute(), h, cx)
}

/// The visible 1 px divider between two panes of row `r` (after pane `k`), or between rows `k` and `k + 1`
/// (`axis` Rows). It is itself grabbable, so the line is never a dead pixel between the two half-zones.
pub(crate) fn divider<V: SplitHost>(
    tab: u64,
    axis: Axis,
    r: usize,
    k: usize,
    cx: &mut Context<V>,
) -> gpui::Stateful<gpui::Div> {
    let id = match axis {
        Axis::Cols => ("split-line-c", r * 16 + k),
        Axis::Rows => ("split-line-r", k),
    };
    let d = div().id(id).flex_none().bg(c(color::SEPARATOR));
    let d = match axis {
        Axis::Cols => d.w(px(splits::GAP)).h_full(),
        Axis::Rows => d.h(px(splits::GAP)).w_full(),
    };
    grab(
        d,
        SplitHandle {
            tab,
            axis,
            row: if axis == Axis::Cols { r } else { 0 },
            divider: k,
        },
        cx,
    )
}

/// Adds the grab zones for pane `i` (row `r`, position `k`) on the sides that have a divider. They must be the last
/// children of the pane so they sit above its terminal.
pub(crate) fn handles<V: SplitHost>(
    d: gpui::Stateful<gpui::Div>,
    tab: u64,
    i: usize,
    r: usize,
    k: usize,
    edges: Edges,
    cx: &mut Context<V>,
) -> gpui::Stateful<gpui::Div> {
    let h = |axis, row, divider| SplitHandle {
        tab,
        axis,
        row,
        divider,
    };
    d.when(edges.left, |d| {
        d.child(
            zone("split-l", i, h(Axis::Cols, r, k.wrapping_sub(1)), cx)
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(ZONE_SIDE)),
        )
    })
    .when(edges.right, |d| {
        d.child(
            zone("split-r", i, h(Axis::Cols, r, k), cx)
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(ZONE_SIDE)),
        )
    })
    .when(edges.top, |d| {
        d.child(
            zone("split-t", i, h(Axis::Rows, 0, r.wrapping_sub(1)), cx)
                .left_0()
                .right_0()
                .top_0()
                .h(px(ZONE_BELOW)),
        )
    })
    .when(edges.bottom, |d| {
        d.child(
            zone("split-b", i, h(Axis::Rows, 0, r), cx)
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(ZONE_ABOVE)),
        )
    })
}

/// The container of a split tab's rows. It follows a divider drag anywhere in the window and ends it on any mouse
/// up; `area` gets its size every frame (a Cell write, no allocation).
pub(crate) fn grid<V: SplitHost>(
    area: std::rc::Rc<std::cell::Cell<Option<(f32, f32)>>>,
    cx: &mut Context<V>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("pane-grid")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .on_drag_move(
            cx.listener(|v: &mut V, ev: &DragMoveEvent<SplitHandle>, _, cx| {
                v.split_drag_moved(ev, cx)
            }),
        )
        .capture_any_mouse_up(cx.listener(|v: &mut V, _: &MouseUpEvent, _, cx| {
            if v.split_drag_settled(cx) {
                cx.notify();
            }
        }))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|v: &mut V, _: &MouseUpEvent, _, cx| {
                if v.split_drag_settled(cx) {
                    cx.notify();
                }
            }),
        )
        .child(
            canvas(
                move |b, _, _| area.set(Some((f32::from(b.size.width), f32::from(b.size.height)))),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
}

/// A row of panes with its height share.
pub(crate) fn row(share: f32) -> gpui::Div {
    div()
        .flex_grow(share)
        .flex_shrink(1.0)
        .flex_basis(px(0.0))
        .min_h_0()
        .flex()
}

/// A pane's frame with its width share in the row; basis 0 so the shares alone decide the widths.
pub(crate) fn cell(i: usize, share: f32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("pane", i))
        .relative()
        .flex_grow(share)
        .flex_shrink(1.0)
        .flex_basis(px(0.0))
        .min_w_0()
        .min_h_0()
        .flex()
}

/// Puts pane `i`'s contents into its frame (the grab zones are added after).
pub(crate) type FillPane<'a, V> =
    dyn FnMut(gpui::Stateful<gpui::Div>, usize, &mut Context<V>) -> gpui::Stateful<gpui::Div> + 'a;

/// A split tab's panes: rows with their height shares, panes with their width shares, a grabbable 1 px divider
/// between neighbours, and each pane's grab zones added after `fill` has put its contents in (so they sit above the
/// terminal and win every press near a divider).
pub(crate) fn pane_layout<V: SplitHost>(
    shares: &splits::Splits,
    cols: usize,
    n: usize,
    tab: u64,
    area: std::rc::Rc<std::cell::Cell<Option<(f32, f32)>>>,
    fill: &mut FillPane<'_, V>,
    cx: &mut Context<V>,
) -> gpui::Stateful<gpui::Div> {
    let rows = splits::row_count(cols, n);
    let mut g = grid(area, cx);
    for r in 0..rows {
        if r > 0 {
            g = g.child(divider(tab, Axis::Rows, 0, r - 1, cx));
        }
        let len = splits::row_len(cols, n, r);
        let mut line = row(shares.row(cols, n, r));
        for k in 0..len {
            if k > 0 {
                line = line.child(divider(tab, Axis::Cols, r, k - 1, cx));
            }
            let i = r * cols + k;
            let edges = Edges {
                left: k > 0,
                right: k + 1 < len,
                top: r > 0,
                bottom: r + 1 < rows,
            };
            let filled = fill(cell(i, shares.width(cols, n, r, k)), i, cx);
            line = line.child(handles(filled, tab, i, r, k, edges, cx));
        }
        g = g.child(line);
    }
    g
}

impl SplitHost for Workspace {
    fn split_drag_moved(&mut self, ev: &DragMoveEvent<SplitHandle>, cx: &mut Context<Self>) {
        self.drag_split(ev, cx)
    }

    fn split_drag_settled(&mut self, cx: &mut Context<Self>) -> bool {
        self.settle_split_drag(cx)
    }

    fn split_equalize(&mut self, tab: u64, cx: &mut Context<Self>) {
        self.equal_splits_of(tab, cx)
    }
}

impl Workspace {
    pub(super) fn tab_by_uid(&self, uid: u64) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| matches!(t, Tab::Terminal(t) if t.uid == uid))
    }

    /// Holds (or releases) every terminal of tab `ti` at its grid size.
    pub(super) fn hold_tab(&mut self, ti: usize, hold: bool, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let views: Vec<_> = t.panes.iter().map(|p| p.view.clone()).collect();
        for v in views {
            v.update(cx, |v, cx| v.hold_resize(hold, cx));
        }
    }

    fn drag_split(&mut self, ev: &DragMoveEvent<SplitHandle>, cx: &mut Context<Self>) {
        let h = *ev.drag(cx);
        let Some(ti) = self.tab_by_uid(h.tab) else {
            return;
        };
        if self.split_drag.is_none() {
            let narrow_before = self.any_narrow(ti, cx);
            self.split_drag = Some(SplitDrag {
                handle: h,
                narrow_before,
            });
            self.hold_tab(ti, true, cx);
        }
        let (pos, extent) = match h.axis {
            Axis::Cols => (
                ev.event.position.x - ev.bounds.origin.x,
                ev.bounds.size.width,
            ),
            Axis::Rows => (
                ev.event.position.y - ev.bounds.origin.y,
                ev.bounds.size.height,
            ),
        };
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.fit_splits();
            if t.splits
                .drag_to(h.axis, h.row, h.divider, f32::from(pos), f32::from(extent))
            {
                cx.notify();
            }
        }
    }

    /// Ends a divider drag: the terminals take their final size on the next frame (one window change each).
    /// Returns whether a drag was in progress.
    pub(super) fn settle_split_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.split_drag.take() else {
            return false;
        };
        if let Some(ti) = self.tab_by_uid(drag.handle.tab) {
            self.hold_tab(ti, false, cx);
            self.warn_if_narrowed(ti, drag.narrow_before, cx);
        }
        true
    }

    /// Whether some pane of tab `ti` is narrower than 80 columns at its current share.
    fn any_narrow(&self, ti: usize, cx: &App) -> bool {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return false;
        };
        let Some((w, _)) = t.area.get() else {
            return false;
        };
        t.panes.iter().enumerate().any(|(i, p)| {
            p.view
                .read(cx)
                .cols_at(t.splits.pane_width(i, w))
                .is_some_and(|c| c < splits::WARN_COLS)
        })
    }

    /// UI_SPEC §1: once per tab, say so when a resize takes a pane below 80 columns.
    fn warn_if_narrowed(&mut self, ti: usize, before: bool, cx: &mut Context<Self>) {
        if before || !self.any_narrow(ti, cx) {
            return;
        }
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
            && !std::mem::replace(&mut t.narrow_warned, true)
        {
            self.info = Some(narrow_note().into());
        }
    }

    /// Keyboard resize: moves the focused pane's divider one 5 % step.
    pub(super) fn nudge_split(&mut self, s: usize, dir: Dir, cx: &mut Context<Self>) {
        let ti = self.active_of(s);
        if self.tmux_nudge(ti, dir, cx) {
            return;
        }
        let before = self.any_narrow(ti, cx);
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return;
        };
        t.fit_splits();
        let size = t.area.get();
        if t.splits.nudge(t.focused, dir, size) {
            self.warn_if_narrowed(ti, before, cx);
            cx.notify();
        }
    }

    /// "Equal pane sizes" for the active tab.
    pub(super) fn equal_splits(&mut self, s: usize, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) {
            let uid = t.uid;
            self.equal_splits_of(uid, cx);
        }
    }

    fn equal_splits_of(&mut self, uid: u64, cx: &mut Context<Self>) {
        let Some(ti) = self.tab_by_uid(uid) else {
            return;
        };
        if self.tmux_equal(ti, cx) {
            return;
        }
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.fit_splits();
            if !t.splits.is_equal() {
                t.splits.reset();
                cx.notify();
            }
        }
    }

    /// Adds `pane` to tab `ti` at `at` (after the pane it was split from), focused. Two panes take `layout` when
    /// given; more make a grid. The split pane's space is shared with the new one. No pane joins multi-input by being
    /// added (MULTI_HOST_SPLIT.md §2.2, Fable S1): while the tab's multi-input is on, the new pane is out ("new")
    /// until the user includes it, PROD or not.
    pub(super) fn insert_pane(
        &mut self,
        ti: usize,
        at: usize,
        mut pane: Pane,
        layout: Option<Layout>,
        cx: &mut Context<Self>,
    ) {
        pane.member = Member::out(Why::New);
        pane.guard = self.pane_guard(&pane, cx);
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.fit_splits();
            let at = at.min(t.panes.len());
            t.panes.insert(at, pane);
            t.focused = at;
            if t.panes.len() > 2 {
                t.layout = Layout::Grid;
            } else if let Some(l) = layout {
                t.layout = l;
            }
            let (cols, n) = (t.cols(), t.panes.len());
            t.splits.split(at.saturating_sub(1), cols, n);
        }
        // The tab's panes changed: a two-step include armed before this no longer confirms (its facts differ too).
        self.disarm(cx);
        self.sync_member_flags(ti, cx);
    }

    /// A pane button on an identity strip: acts on that pane (it becomes the tab's focused pane first).
    pub(super) fn pane_action(
        &mut self,
        view: &Entity<TerminalView>,
        action: PaneAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ti = self.active_in(window);
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return;
        };
        // Only the visible tab's strips can be clicked; anything else is stale.
        let Some(pi) = t.panes.iter().position(|p| &p.view == view) else {
            return;
        };
        t.focused = pi;
        match action {
            PaneAction::SplitRight => self.split(Layout::Columns, window, cx),
            PaneAction::SplitDown => self.split(Layout::Rows, window, cx),
            PaneAction::Close => self.request_close_pane(view.clone(), window, cx),
        }
    }

    /// "Confirm closing live sessions" off (issue #227): a live split pane closes without the sheet unless its session
    /// is PROD.
    /// A pane of tmux always asks: its program ends on the host.
    fn pane_closes_unasked(&self, view: &Entity<TerminalView>, cx: &App) -> bool {
        !self.confirm_close
            && view.read(cx).tmux().is_none()
            && !self.tabs.iter().any(|t| {
                matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == view && self.pane_is_prod(p, cx)))
            })
    }

    /// Closes the pane holding `view`, asking first while its session is live (the same close sheet as a tab:
    /// it names the host, and a PROD pane has no keyboard default). The only pane of a tab closes the tab.
    pub(super) fn request_close_pane(
        &mut self,
        view: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ti) = self.tabs.iter().position(
            |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| p.view == view)),
        ) else {
            return;
        };
        let split = matches!(&self.tabs[ti], Tab::Terminal(t) if t.panes.len() > 1);
        // Files edited in a local editor on this pane's connection: the card asks first (SFTP-006).
        if split && self.edits_guard(super::edit_guard::GuardThen::Pane(view.clone()), window, cx) {
            return;
        }
        // A local shell with nothing running under it closes without asking (S3.01), like an exited pane.
        let idle_shell = || {
            view.read(cx)
                .local_shell_pid()
                .is_some_and(|pid| crate::shell_idle::idle_of(&[pid]).contains(&pid))
        };
        let work = self.closing_work(&[ti], Some(&view), cx);
        let works = work.cuts_off() && (self.confirm_close || !work.prod.is_empty());
        if !split {
            self.request_close(vec![ti], window, cx);
        } else if !works
            && (view.read(cx).exited() || idle_shell() || self.pane_closes_unasked(&view, cx))
        {
            self.close_pane_of(&view, window, cx);
        } else if !self.sheet_taken_elsewhere(window, cx) {
            self.claim_sheet(window);
            self.menu = None;
            self.pending_pane = Some(view);
            self.pending_disconnect = false;
            self.pending_close = Some(Vec::new());
            self.close_on_confirm = false;
            window.focus(&self.close_focus, cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The workspace source without its tests, and one function's body from it.
    fn body(name: &str) -> &'static str {
        let src = include_str!("workspace.rs");
        let src = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let here = include_str!("pane_split.rs");
        let here = here.split("#[cfg(test)]\nmod tests").next().unwrap_or(here);
        let (src, at) = match src.find(&format!("fn {name}(")) {
            Some(at) => (src, at),
            None => (
                here,
                here.find(&format!("fn {name}("))
                    .unwrap_or_else(|| panic!("fn {name} exists")),
            ),
        };
        let end = src[at..].find("\n    }\n").expect("end of fn");
        &src[at..at + end]
    }

    #[test]
    fn closing_to_one_pane_ends_multi_input() {
        // Closing a pane and moving it out leave the tab by one path (issue #342): `remove_pane`.
        let close = body("close_pane_of");
        assert!(close.contains("drop(self.remove_pane(ti, pi, cx))"));
        let moves = include_str!("pane_move.rs");
        let at = moves.find("fn remove_pane(").expect("fn remove_pane");
        let remove = &moves[at..at + moves[at..].find("\n    }\n").expect("end of fn")];
        assert!(remove.contains("t.broadcast = multi_input::after_leave(n, t.broadcast);"));
        assert!(remove.contains("self.sync_member_flags(ti, cx);"));
    }

    /// Fable S1 / M1: no pane joins multi-input by being added to a tab, PROD or not: it is out ("new") until the
    /// user includes it. Every way a pane joins a tab goes through insert_pane.
    #[test]
    fn a_new_pane_never_joins_multi_input_by_itself() {
        let ins = body("insert_pane");
        assert!(ins.contains("pane.member = Member::out(Why::New);"));
        assert!(ins.contains("self.sync_member_flags(ti, cx);"));
        assert!(body("split").contains("self.insert_pane("));
        let src = include_str!("workspace.rs");
        let src = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        assert!(
            !src.contains("panes.insert("),
            "panes join a tab only through insert_pane"
        );
    }

    /// M1, the source-structure half: a pane becomes a multi-input receiver only by Start, Include on that pane or
    /// the confirmed "Include all". The three writers of `multi_input` (the only code that can make a member that
    /// is in) are called from those three functions and nowhere else in the app (every source file is read, so a
    /// new file can't slip by), and Include on one pane and Include all are reached only through the two-step press.
    /// Gap, stated: `Member` is `Copy`, so a copy of an "in" member from one pane to another would not be caught here.
    #[test]
    fn only_start_include_and_include_all_make_a_receiver() {
        let writers = [
            ("at_start", "start_multi_input"),
            ("included", "include_pane"),
            ("included_all", "include_all"),
        ];
        for (call, owner) in writers {
            assert!(
                body(owner).contains(&format!("multi_input::{call}(")),
                "{owner} calls {call}"
            );
        }
        // A call of `name(` that is not part of a longer identifier and not its definition. The three writers are
        // free functions, so `x.included(` is some other type's method; Include and Include all are workspace methods.
        let calls = |src: &str, name: &str| -> usize {
            let pat = format!("{name}(");
            let method = name.starts_with("include_");
            src.match_indices(&pat)
                .filter(|(at, _)| {
                    let before = src[..*at].chars().next_back();
                    let ident = before.is_some_and(|c| c.is_alphanumeric() || c == '_');
                    let dot = before == Some('.');
                    !ident && (method || !dot) && !src[..*at].ends_with("fn ")
                })
                .count()
        };
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = 0;
        for entry in std::fs::read_dir(&dir).expect("src") {
            let path = entry.expect("entry").path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            if !name.ends_with(".rs") || name.starts_with("multi_input") {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&path).expect("read");
            let src = text
                .split("#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or(&text);
            for (call, owner) in writers.iter().copied().chain([
                ("include_pane", "include_press"),
                ("include_all", "include_press"),
            ]) {
                let n = calls(src, call);
                let allowed = if name == "workspace.rs" {
                    calls(body(owner), call)
                } else {
                    0
                };
                assert_eq!(n, allowed, "{call}( in {name}: only in {owner}");
                assert!(
                    !src.contains(&format!("multi_input::{{{call}"))
                        && !src.contains(&format!("multi_input::{call};")),
                    "{call} is never imported by name in {name}"
                );
            }
        }
        assert!(files > 50, "every source file was read: {files}");
        // Include on a PROD or ADMIN pane, and Include all, go through the two-step press.
        let press = body("include_press");
        assert!(press.contains("multi_input::confirm("));
        assert!(press.contains("Target::Pane(id) => self.include_pane(ti, id, cx)"));
        assert!(press.contains("Target::AllGuarded => self.include_all(ti, cx)"));
        // The only real guard rise (a session or label edited to PROD) reaches the members (Fable A1 review M2).
        assert!(body("rebind_open").contains("self.refresh_all_members(cx);"));
    }

    #[test]
    fn strip_close_asks_like_the_shortcut_and_never_closes_a_live_pane_directly() {
        // ⌘W and the strip's Close button take the same path.
        let src = include_str!("workspace.rs");
        assert!(src.contains("TerminalEvent::Pane(a) => ws.pane_action(view, *a, window, cx)"));
        assert!(src.contains("ws.request_close_pane(view, window, cx)"));
        assert!(body("pane_action").contains("PaneAction::Close => self.request_close_pane("));
        let close = body("request_close_pane");
        // A live pane of a split goes to the close sheet (pending_pane), the only pane closes through the tab's
        // guard; only an exited pane closes at once.
        assert!(close.contains("self.pending_pane = Some(view)"));
        assert!(close.contains("self.request_close(vec![ti]"));
        let direct = close
            .find("self.close_pane_of(")
            .expect("exited panes close");
        let exited = close.find(".exited()").expect("checks exited");
        assert!(exited < direct, "close_pane_of only after the exited check");
        // The close sheet for a PROD target has no keyboard default (UI_SPEC §5).
        assert!(src.contains("PROD: no keyboard default, a click is required."));
    }

    #[test]
    fn the_strip_split_buttons_reuse_the_split_flow() {
        let action = body("pane_action");
        assert!(action.contains("PaneAction::SplitRight => self.split(Layout::Columns"));
        assert!(action.contains("PaneAction::SplitDown => self.split(Layout::Rows"));
        // The clicked pane is the one split or closed.
        assert!(action.contains("t.focused = pi"));
    }

    #[test]
    fn a_drag_resizes_terminals_once_when_it_settles() {
        assert!(body("drag_split").contains("self.hold_tab(ti, true"));
        assert!(body("settle_split_drag").contains("self.hold_tab(ti, false"));
        // A drag that ends outside the grid (or is lost) still settles.
        let src = include_str!("workspace.rs");
        assert!(src.contains("self.split_drag.is_some() && !cx.has_active_drag()"));
        let tv = include_str!("terminal_view.rs");
        assert!(tv.contains(
            "if new == self.session.size() || self.resize_held {\n            return None;"
        ));
    }

    #[test]
    fn grab_zones_are_seven_to_nine_px() {
        let cols = 2.0 * ZONE_SIDE + splits::GAP;
        let rows = ZONE_ABOVE + ZONE_BELOW + splits::GAP;
        assert!((7.0..=9.0).contains(&cols), "{cols}");
        assert!((7.0..=9.0).contains(&rows), "{rows}");
        assert_eq!(splits::GAP, 1.0, "the visible divider is 1 px");
    }
}

/// Real GPUI hit-testing (headless test platform): presses near a divider go to the divider, never to a terminal
/// (coordinator check on PR #4: a press on the line started a selection in the left pane and the divider stayed).
#[cfg(test)]
mod hit_tests {
    use super::*;
    use gpui::{
        Bounds, Modifiers, MouseMoveEvent, Pixels, Point, TestApp, TestAppWindow, WindowBounds,
        WindowOptions, point, size,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    const W: f32 = 801.0;
    const H: f32 = 601.0;

    /// The pane layout the workspace draws, with real terminal views (stream sessions that never connect, so no
    /// PTY or network), hosted by a minimal [`SplitHost`] that applies drags like the workspace does.
    struct Harness {
        shares: splits::Splits,
        cols: usize,
        terms: Vec<Entity<TerminalView>>,
        area: Rc<Cell<Option<(f32, f32)>>>,
        dragging: bool,
        settled: usize,
    }

    impl SplitHost for Harness {
        fn split_drag_moved(&mut self, ev: &DragMoveEvent<SplitHandle>, cx: &mut Context<Self>) {
            let h = *ev.drag(cx);
            self.dragging = true;
            let (pos, extent) = match h.axis {
                Axis::Cols => (
                    ev.event.position.x - ev.bounds.origin.x,
                    ev.bounds.size.width,
                ),
                Axis::Rows => (
                    ev.event.position.y - ev.bounds.origin.y,
                    ev.bounds.size.height,
                ),
            };
            if self
                .shares
                .drag_to(h.axis, h.row, h.divider, f32::from(pos), f32::from(extent))
            {
                cx.notify();
            }
        }

        fn split_drag_settled(&mut self, _: &mut Context<Self>) -> bool {
            if std::mem::take(&mut self.dragging) {
                self.settled += 1;
                return true;
            }
            false
        }

        fn split_equalize(&mut self, _: u64, cx: &mut Context<Self>) {
            self.shares.reset();
            cx.notify();
        }
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let terms = self.terms.clone();
            let mut fill =
                move |frame: gpui::Stateful<gpui::Div>, i: usize, _: &mut Context<Self>| {
                    frame.child(terms[i].clone())
                };
            let n = self.terms.len();
            div().size_full().child(pane_layout(
                &self.shares,
                self.cols,
                n,
                1,
                self.area.clone(),
                &mut fill,
                cx,
            ))
        }
    }

    fn term(cx: &mut App) -> Entity<TerminalView> {
        let spec = myxterm_terminal::StreamSpec {
            connecting: None,
            // Never opens: the session's reader thread parks in `connect`, so it never posts a notice. A failure or
            // exit notice would wake the view's task from a thread GPUI's test scheduler doesn't own, which it rejects
            // as non-deterministic.
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        let identity = Identity::Telnet {
            host: "lab-sw".into(),
            port: 23,
            via: None,
        };
        TerminalView::open_stream(spec, identity, cx).expect("stream view")
    }

    fn open(cols: usize, n: usize) -> (TestApp, TestAppWindow<Harness>) {
        let mut app = TestApp::new();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(W), px(H)),
            })),
            ..Default::default()
        };
        let mut win = app.open_window_with_options(options, move |_, cx| Harness {
            shares: splits::Splits::new(cols, n),
            cols,
            terms: (0..n).map(|_| term(cx)).collect(),
            area: Default::default(),
            dragging: false,
            settled: 0,
        });
        win.draw();
        (app, win)
    }

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    /// Presses at `from`, drags to `to` in steps, releases; returns (any terminal selecting, harness settled count).
    fn drag(win: &mut TestAppWindow<Harness>, from: Point<Pixels>, to: Point<Pixels>) {
        win.simulate_mouse_move(from);
        win.draw();
        win.simulate_mouse_down(from, MouseButton::Left);
        for s in 1..=4 {
            let t = s as f32 / 4.0;
            let p = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            win.simulate_event(MouseMoveEvent {
                position: p,
                modifiers: Modifiers::default(),
                pressed_button: Some(MouseButton::Left),
            });
            win.draw();
        }
        win.simulate_mouse_up(to, MouseButton::Left);
        win.draw();
    }

    fn selecting(win: &TestAppWindow<Harness>) -> bool {
        win.read(|h, cx| h.terms.iter().any(|t| t.read(cx).is_selecting()))
    }

    #[test]
    fn every_press_within_four_px_of_a_column_divider_resizes_and_never_selects() {
        // Two panes side by side in 801 px: the divider is the 1 px column at x = 400..401.
        let line = 400.5;
        for dx in [-4.0f32, -3.0, -1.5, -0.5, 0.0, 0.5, 1.5, 3.0, 4.0] {
            let (_app, mut win) = open(2, 2);
            let from = at(line + dx, 300.0);
            drag(&mut win, from, at(line + dx - 150.0, 300.0));
            assert!(!selecting(&win), "press at {dx:+} px started a selection");
            let (w0, settled) = win.read(|h, _| (h.shares.width(2, 2, 0, 0), h.settled));
            assert!(
                w0 < 0.36,
                "press at {dx:+} px: left share {w0} (divider didn't move)"
            );
            assert_eq!(settled, 1, "press at {dx:+} px: the drag settles once");
        }
    }

    #[test]
    fn every_press_within_four_px_of_a_row_divider_resizes_and_never_selects() {
        // Two panes stacked in 601 px: the divider is the 1 px row at y = 300..301.
        let line = 300.5;
        for dy in [-4.0f32, -3.0, -1.5, -0.5, 0.0, 0.5, 1.5, 3.0, 4.0] {
            let (_app, mut win) = open(1, 2);
            let from = at(400.0, line + dy);
            drag(&mut win, from, at(400.0, line + dy + 120.0));
            assert!(!selecting(&win), "press at {dy:+} px started a selection");
            let r0 = win.read(|h, _| h.shares.row(1, 2, 0));
            assert!(
                r0 > 0.65,
                "press at {dy:+} px: top share {r0} (divider didn't move)"
            );
        }
    }

    #[test]
    fn a_press_inside_a_pane_still_selects_and_moves_no_divider() {
        let (_app, mut win) = open(2, 2);
        drag(&mut win, at(200.0, 300.0), at(100.0, 300.0));
        // Released: the selection is made and the terminal no longer selecting; check mid-drag instead.
        win.simulate_mouse_move(at(200.0, 300.0));
        win.draw();
        win.simulate_mouse_down(at(200.0, 300.0), MouseButton::Left);
        win.draw();
        assert!(
            win.read(|h, cx| h.terms[0].read(cx).is_selecting()),
            "a press in the terminal is the terminal's"
        );
        win.simulate_mouse_up(at(200.0, 300.0), MouseButton::Left);
        assert!(win.read(|h, _| h.shares.is_equal()), "no divider moved");
    }

    #[test]
    fn a_selection_released_outside_its_pane_never_follows_a_later_divider_drag() {
        let (_app, mut win) = open(2, 2);
        // Select in the left pane and let go over the right one (the left terminal never sees that mouse up).
        drag(&mut win, at(200.0, 300.0), at(600.0, 300.0));
        assert!(!selecting(&win), "a release anywhere ends the selection");
        // Then drag the divider left across the left pane.
        drag(&mut win, at(400.5, 300.0), at(250.0, 300.0));
        assert!(!selecting(&win));
        assert!(win.read(|h, _| h.shares.width(2, 2, 0, 0)) < 0.36);
    }

    /// One painted frame of a pane: (grid size of the screen drawn, the pane's grid size then).
    type Frame = ((u16, u16), (u16, u16));

    /// Per pane, every frame painted since the last call.
    fn drawn(win: &mut TestAppWindow<Harness>) -> Vec<Vec<Frame>> {
        win.update(|h, _, cx| {
            h.terms
                .iter()
                .map(|t| t.update(cx, |v, _| v.take_drawn_frames()))
                .collect()
        })
    }

    /// BUG-086: a pane takes its new size in the canvas prepaint of the frame that lays it out, after that frame
    /// read the screen, and GPUI drops a notify made while a frame is being drawn. So that frame itself must draw
    /// the resized screen; before the fix it drew the old one into the new bounds and kept it until more output
    /// arrived (stale prompt rows, the cursor in the wrong place after "Change split layout").
    #[test]
    fn every_pane_draws_its_new_size_in_the_frame_that_resizes_it() {
        let n = 4;
        let (_app, mut win) = open(n, n);
        let mut before: Vec<(u16, u16)> =
            win.read(|h, cx| h.terms.iter().map(|t| t.read(cx).grid_size()).collect());
        drawn(&mut win);
        // Columns → rows → grid → columns → rows, like Pane › Change split layout.
        for cols in [1, 2, n, 1] {
            win.update(|h, _, cx| {
                h.cols = cols;
                h.shares = splits::Splits::new(cols, n);
                cx.notify();
            });
            win.draw();
            let frames = drawn(&mut win);
            for (i, pane) in frames.iter().enumerate() {
                let grid = pane.last().expect("the pane was drawn").1;
                assert_ne!(grid, before[i], "layout {cols}: pane {i} was resized");
                for (drawn, grid) in pane {
                    assert_eq!(
                        drawn, grid,
                        "layout {cols}: pane {i} drew a {drawn:?} screen on a {grid:?} grid"
                    );
                }
                before[i] = grid;
            }
        }
    }

    #[test]
    fn a_grid_has_both_dividers_working() {
        // 2 × 2 grid: the row divider spans the width, each row has its own column divider.
        let (_app, mut win) = open(2, 4);
        drag(&mut win, at(600.0, 300.5), at(600.0, 200.5));
        assert!(!selecting(&win));
        assert!(win.read(|h, _| h.shares.row(2, 4, 0)) < 0.4);
        let (_app, mut win) = open(2, 4);
        drag(&mut win, at(400.5, 500.0), at(600.5, 500.0));
        assert!(!selecting(&win));
        assert!(
            win.read(|h, _| h.shares.width(2, 4, 1, 0)) > 0.65,
            "bottom row moved"
        );
        assert!(
            (win.read(|h, _| h.shares.width(2, 4, 0, 0)) - 0.5).abs() < 1e-4,
            "top row unchanged"
        );
    }
}
