//! Issue #213: a tab dragged onto the terminal joins the tab shown there as a split (TAB_DETACH_342 §8.3). Nothing
//! reconnects; it is [`Workspace::join_tab_into`] with a place. The half of the pane that lights up is where the
//! dragged tab goes. Holding the dragged tab on another tab shows that tab, so one can join a tab that wasn't shown.
//! Without a mouse: tab menu > Pin, group or move tab > Join into, or "Split with an open tab…" in the palette.

use super::tab_menu_view::DraggedTab;
use super::*;
use gpui::{DragMoveEvent, Pixels, Point, Task};
use myxterm_l10n::tr;

/// How long a dragged tab rests on another one before that one is shown.
const SPRING: std::time::Duration = std::time::Duration::from_millis(600);

/// The side of a pane a dragged tab goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    /// After the pane (else before it).
    fn after(self) -> bool {
        matches!(self, Side::Right | Side::Bottom)
    }

    fn layout(self) -> Layout {
        match self {
            Side::Left | Side::Right => Layout::Columns,
            Side::Top | Side::Bottom => Layout::Rows,
        }
    }
}

/// The side of a pane of `w` x `h` nearest to the point (`x`, `y`) in it. `two`: the tab will hold two panes, side by
/// side or stacked. More make a grid, where a pane only goes before or after another, so only left and right count.
fn side_at(x: f32, y: f32, w: f32, h: f32, two: bool) -> Side {
    let (x, y) = (x / w.max(1.0) - 0.5, y / h.max(1.0) - 0.5);
    match (two && y.abs() > x.abs(), x < 0.0, y < 0.0) {
        (true, _, true) => Side::Top,
        (true, _, false) => Side::Bottom,
        (false, true, _) => Side::Left,
        (false, false, _) => Side::Right,
    }
}

/// A tab being dragged.
pub(crate) struct TabDrag {
    pub(super) key: u64,
    /// The pane under the pointer (its tab, its place) and the side the tab would go to.
    over: Option<(u64, usize, Side)>,
    /// The other tab the pointer rests on, and the timer that shows it.
    spring: Option<(u64, Task<()>)>,
    /// The pointer is outside the window: letting go moves the tab out (tab_drag_out.rs).
    pub(super) away: bool,
}

impl Workspace {
    pub(super) fn tab_drag_started(&mut self, key: u64, cx: &mut Context<Self>) {
        self.tab_drag = Some(TabDrag {
            key,
            over: None,
            spring: None,
            away: false,
        });
        cx.notify();
    }

    /// The drag ended somewhere (dropped, Escape, outside the window): nothing of it stays on screen.
    pub(super) fn settle_tab_drag(&mut self, cx: &App) {
        if self.tab_drag.is_some() && !cx.has_active_drag() {
            self.tab_drag = None;
        }
    }

    /// Whether the dragged tab can join terminal tab `dst`: `None`: it is no terminal tab, the same tab or in
    /// another window. `Some(Err)`: no room.
    fn drag_joins(&self, dst: u64) -> Option<Result<usize, &'static str>> {
        let (si, di) = (
            self.tab_index(self.tab_drag.as_ref()?.key)?,
            self.tab_index(dst)?,
        );
        let (Tab::Terminal(s), Tab::Terminal(d)) = (&self.tabs[si], &self.tabs[di]) else {
            return None;
        };
        if si == di || self.strip_of(si) != self.strip_of(di) {
            return None;
        }
        // tmux places the panes of its windows.
        if s.tmux.is_some() || d.tmux.is_some() {
            return None;
        }
        let n = s.panes.len() + d.panes.len();
        Some(if pane_move::join_fits(d.panes.len(), s.panes.len()) {
            Ok(n)
        } else {
            Err(pane_move::too_many_panes())
        })
    }

    /// The drop zone over pane `pi` of terminal tab `uid` while a tab that can join it is dragged; `None` otherwise,
    /// so it never sits over a terminal in normal use.
    pub(super) fn tab_drop_zone(
        &self,
        uid: u64,
        pi: usize,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let drag = self.tab_drag.as_ref().filter(|_| cx.has_active_drag())?;
        let joins = self.drag_joins(uid)?;
        let side = drag
            .over
            .filter(|(u, p, _)| (*u, *p) == (uid, pi))
            .map(|o| o.2);
        let zone = div()
            .id(("tab-drop", pi))
            .debug_selector(move || format!("tab-drop-{pi}"))
            .absolute()
            .inset_0()
            .on_drag_move(
                cx.listener(move |ws, ev: &DragMoveEvent<DraggedTab>, _, cx| {
                    let b = ev.bounds;
                    let at = b
                        .contains(&ev.event.position)
                        .then(|| ev.event.position - b.origin);
                    ws.tab_drag_at(uid, pi, at, b.size, cx);
                }),
            )
            .on_drop(cx.listener(move |ws, d: &DraggedTab, window, cx| {
                ws.drop_tab_on_pane(d.key, uid, pi, window, cx);
            }));
        Some(match (joins, side) {
            (_, None) => zone,
            (Err(why), Some(_)) => zone.flex().items_center().justify_center().child(
                div()
                    .px_3()
                    .py_1()
                    .rounded(px(size::R_MD))
                    .bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(color::WARN))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT))
                    .child(why),
            ),
            (Ok(_), Some(side)) => {
                let half = div()
                    .absolute()
                    .border_2()
                    .border_color(c(color::ACCENT))
                    .bg(c(color::ACCENT).opacity(0.2));
                zone.child(match side {
                    Side::Left => half.top_0().bottom_0().left_0().w(gpui::relative(0.5)),
                    Side::Right => half.top_0().bottom_0().right_0().w(gpui::relative(0.5)),
                    Side::Top => half.left_0().right_0().top_0().h(gpui::relative(0.5)),
                    Side::Bottom => half.left_0().right_0().bottom_0().h(gpui::relative(0.5)),
                })
            }
        })
    }

    /// The pointer moved during a tab drag: at `at` inside pane `pi` of tab `uid`, or outside it.
    fn tab_drag_at(
        &mut self,
        uid: u64,
        pi: usize,
        at: Option<Point<Pixels>>,
        size: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let two = matches!(self.drag_joins(uid), Some(Ok(2)));
        let Some(d) = &mut self.tab_drag else { return };
        let mine = matches!(d.over, Some((u, p, _)) if (u, p) == (uid, pi));
        let over = match at {
            Some(p) => Some((
                uid,
                pi,
                side_at(
                    p.x.into(),
                    p.y.into(),
                    size.width.into(),
                    size.height.into(),
                    two,
                ),
            )),
            None if mine => None,
            None => return,
        };
        if d.over != over {
            d.over = over;
            cx.notify();
        }
    }

    fn drop_tab_on_pane(
        &mut self,
        key: u64,
        uid: u64,
        pi: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drag = self.tab_drag.take();
        cx.notify();
        if let Some((u, p, side)) = drag.and_then(|d| d.over)
            && (u, p) == (uid, pi)
        {
            let place = pane_move::JoinPlace {
                at: pi + usize::from(side.after()),
                layout: side.layout(),
            };
            self.join_tab_at(key, uid, Some(place), window, cx);
        }
    }

    /// The pointer moved during a tab drag, `inside` the strip's tab `key` or not: after [`SPRING`] on it that tab is
    /// shown, so the dragged one can be dropped on its terminal.
    pub(super) fn tab_drag_on_pill(&mut self, key: u64, inside: bool, cx: &mut Context<Self>) {
        let shown = self.tab_index(key).is_some_and(|i| self.is_shown(i));
        let Some(d) = &mut self.tab_drag else { return };
        let waiting = d.spring.as_ref().is_some_and(|(k, _)| *k == key);
        if !inside {
            if waiting {
                d.spring = None;
            }
            return;
        }
        if waiting || shown || d.key == key {
            return;
        }
        let timer = cx.background_executor().timer(SPRING);
        let task = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |ws, cx| {
                let here = ws.tab_drag.as_ref().and_then(|d| d.spring.as_ref());
                if here.is_some_and(|(k, _)| *k == key)
                    && cx.has_active_drag()
                    && let Some(i) = ws.tab_index(key)
                {
                    let win = ws.strips[ws.strip_of(i)].win;
                    ws.in_strip(win, cx, move |ws, window, cx| {
                        if let Some(i) = ws.tab_index(key) {
                            ws.activate(i, window, cx);
                        }
                    });
                }
            });
        });
        d.spring = Some((key, task));
    }

    /// "Split with an open tab…" (palette): the tab menu's section with the tabs this one can join.
    pub(super) fn open_join_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let i = self.active_in(window);
        let Some(key) = self.tabs.get(i).map(Tab::key) else {
            return;
        };
        if self.join_targets(key, cx).is_empty() {
            self.info =
                Some(tr!("There is no other terminal tab in this window to split with.").into());
            cx.notify();
            return;
        }
        self.open_tab_menu_by_key(key, window, cx);
        self.run_menu_action(Some(key), tab_menu::Action::MoveMore, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_side_wins_and_a_grid_has_only_before_and_after() {
        let at = |x, y, two| side_at(x, y, 800.0, 400.0, two);
        assert_eq!(at(10.0, 200.0, true), Side::Left);
        assert_eq!(at(790.0, 200.0, true), Side::Right);
        assert_eq!(at(400.0, 5.0, true), Side::Top);
        assert_eq!(at(420.0, 390.0, true), Side::Bottom);
        // By share of the pane, not by pixels: 150 of 800 is nearer than 90 of 400.
        assert_eq!(at(150.0, 90.0, true), Side::Left);
        assert_eq!(at(390.0, 5.0, false), Side::Left);
        assert_eq!(at(410.0, 395.0, false), Side::Right);
        assert_eq!(
            side_at(0.0, 0.0, 0.0, 0.0, true),
            Side::Left,
            "no division by zero"
        );
    }
}
