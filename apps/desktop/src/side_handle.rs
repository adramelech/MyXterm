//! The handle on the inner edge of the session list and of the Files panel (SESS-136): a thin strip over the panel's
//! whole height with an arrow in its middle.
//!
//! Dragged, it changes the panel's width. Dragged to where less than half of the least width would be left, the panel is
//! gone, which shows at once and counts when the button comes up; the width it had stays for the next time. A click on
//! the arrow does what the menu and the shortcut do ([`Workspace::toggle_sidebar`], [`Workspace::toggle_files`]).
//!
//! While the panel is closed, a line and the arrow stay at the window's edge, over what is there: it has the whole
//! width, and only the arrow takes the mouse. Text is selected and the terminal's scroll bar moved up to the edge.
//!
//! The arrow looks as narrow as the strip and takes the mouse in 24 x 24 px (UI_SPEC §18), so it lies over what is beside
//! the strip. Of a closed panel, over a terminal or a remote desktop, it takes 8 x 48 px: as wide as the terminal's empty
//! edge, so text is selected from the first and the last column there, too.
//!
//! Its place is always the same, the middle. While the mouse is on a terminal's scroll bar and the thumb is under the
//! arrow, the thumb has the place ([`Workspace::arrow_yields`]); pages and lists of files, whose bars are at that edge as
//! well, end before it ([`Workspace::arrow_room`]).
//!
//! The mouse on it never takes the keyboard. The terminals hold their grid size during a drag, so each gets one window
//! change (as with a split divider, pane_split.rs).

use super::strips::{MAIN_STRIP, WinId};
use super::*;
use crate::files_auto;
use gpui::{CursorStyle, DragMoveEvent, MouseUpEvent};
use myxterm_l10n::tr;

/// The strip's width, and the arrow's as it is seen.
pub(crate) const W: f32 = 8.0;
/// The least a pointer target may measure.
pub(crate) const TARGET: f32 = 24.0;
/// The height of a target that is only [`W`] wide.
const TALL: f32 = 48.0;
/// Between the arrow and what it gives way to.
const GAP: f32 = 2.0;
/// A press on the arrow is a click as long as the mouse moves no further than this.
pub(crate) const UNSTEADY: f64 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Panel {
    Sessions,
    /// The Files panel of a window.
    Files(WinId),
    /// The list of tabs at the side of every window (APP-126). Its handle has no arrow.
    Tabs,
}

/// A view with transfers under its files.
enum Transfers {
    Dock(Entity<FilesPanel>),
    Commander(Entity<CommanderView>),
}

/// What a drag of a handle carries.
struct HandleDrag(Panel);

/// The arrow of a handle: a button of `size` that looks as narrow as the strip.
pub(crate) fn arrow(
    id: impl Into<gpui::ElementId>,
    what: &'static str,
    chevron: &'static str,
    seen: Seen,
    size: gpui::Size<gpui::Pixels>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .group("side-arrow")
        .role(gpui::Role::Button)
        .aria_label(what)
        // The strip and what else is behind it aren't meant, except by the wheel.
        .block_mouse_except_scroll()
        .absolute()
        .w(size.width)
        .h(size.height)
        .flex()
        .items_center()
        .map(|d| match seen {
            Seen::Left => d.justify_start(),
            Seen::Middle => d.justify_center(),
            Seen::Right => d.justify_end(),
            Seen::Top => d.items_start(),
        })
        .cursor_pointer()
        .child(
            div()
                .map(|d| match seen {
                    Seen::Top => d.w_full().h(px(W)),
                    _ => d.w(px(W)).h(px(TARGET)),
                })
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(2.0))
                .bg(c(color::RAISED))
                .group_hover("side-arrow", |s| s.bg(c(color::HOVER)))
                .child(
                    icon(chevron, 10.0, color::TEXT_SECONDARY)
                        .group_hover("side-arrow", |s| s.text_color(c(color::TEXT))),
                ),
        )
}

/// Where on its target an arrow is seen.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Seen {
    Left,
    Middle,
    Right,
    /// The strip lies between two things one above the other (transfers_pane.rs).
    Top,
}

/// Where the arrows are: the column over the whole height in which each was drawn last, and the arrow in it.
pub(super) type ArrowsAt = std::rc::Rc<
    std::cell::RefCell<
        Vec<(
            Panel,
            gpui::Bounds<gpui::Pixels>,
            gpui::Bounds<gpui::Pixels>,
        )>,
    >,
>;

/// A drag that runs.
pub(super) struct SideDrag {
    panel: Panel,
    was_open: bool,
    /// What is drawn, and what holds once the button comes up.
    open: bool,
    /// The user's width before: it comes back when the drag ends with the panel closed.
    before: Option<f32>,
}

impl Workspace {
    /// Whether the session list is drawn: a drag of its handle shows what it will do.
    pub(super) fn sidebar_drawn(&self) -> bool {
        match &self.side_drag {
            Some(d) if d.panel == Panel::Sessions => d.open,
            _ => self.sidebar_open,
        }
    }

    /// The same for the list of tabs at the side.
    pub(super) fn tabs_drawn_at_side(&self) -> bool {
        match &self.side_drag {
            Some(d) if d.panel == Panel::Tabs => d.open,
            _ => self.tabs_side,
        }
    }

    /// The same for the Files dock of strip `s`.
    pub(super) fn dock_drawn(&self, s: usize, cx: &App) -> bool {
        match &self.side_drag {
            Some(d) if d.panel == self.files_panel(s) => d.open,
            _ => self.dock_visible(s, cx),
        }
    }

    /// What the Files dock of strip `s` takes from the strip's width `area`, with its handle.
    pub(super) fn dock_space(&self, s: usize, area: f32, cx: &App) -> f32 {
        if self.dock_drawn(s, cx) {
            files_auto::dock_width(area, self.files_width) + W
        } else {
            0.0
        }
    }

    /// Whether the tab that strip `s` shows can have a Files panel: one of its panes is an SSH session.
    fn can_have_files(&self, s: usize, cx: &App) -> bool {
        matches!(self.tabs.get(self.active_of(s)), Some(Tab::Terminal(t))
            if t.panes.iter().any(|p| matches!(p.view.read(cx).identity(), Identity::Ssh(_))))
    }

    fn files_panel(&self, s: usize) -> Panel {
        Panel::Files(self.strips[s].win)
    }

    /// The content of strip `s` with its Files dock and the dock's handle, in any window.
    pub(super) fn with_dock(
        &self,
        s: usize,
        content: Option<gpui::AnyElement>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let area = self.tab_area(window);
        let (panel, open) = (self.files_panel(s), self.dock_drawn(s, cx));
        let dock = files_auto::dock_width(area, self.files_width);
        let handle = open || self.can_have_files(s, cx);
        if !handle {
            self.arrows_at.borrow_mut().retain(|(p, ..)| *p != panel);
        }
        let (beside, dock_ends) = self.arrow_room(s, cx);
        // On the left the list's arrow lies over the first pixels of the panel: its rows begin after it.
        let starts = match (
            self.files_left && self.both_on_one_side(s),
            self.sidebar_drawn(),
        ) {
            (false, _) => 0.0,
            (_, true) => TARGET - W,
            (_, false) => TARGET,
        };
        let row = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .when(self.files_left, |d| d.flex_row_reverse())
            .child(div().flex_1().min_w_0().pr(px(beside)).children(content))
            .when(open, |d| {
                d.child(self.side_handle(panel, cx)).child(
                    div()
                        .debug_selector(move || format!("files-dock-{s}"))
                        .w(px(dock))
                        .flex_none()
                        .pr(px(dock_ends))
                        .pl(px(starts))
                        .child(self.files_dock(s, cx)),
                )
            })
            // Last: it lies over what is on both sides of the strip.
            .when(handle, |d| d.child(self.side_arrow(panel, s, dock, cx)));
        Self::follow_handle(row, panel, cx)
    }

    /// `row` holds the panel at one of its ends: it follows the drags of the panel's handle.
    pub(super) fn follow_handle<E: InteractiveElement>(
        row: E,
        panel: Panel,
        cx: &mut Context<Self>,
    ) -> E {
        row.on_drag_move(
            cx.listener(move |ws, ev: &DragMoveEvent<HandleDrag>, window, cx| {
                if ev.drag(cx).0 != panel {
                    return;
                }
                if let Some((_, from)) = ws.arrow_press {
                    if (ev.event.position - from).magnitude() <= UNSTEADY {
                        return;
                    }
                    ws.arrow_press = None;
                }
                let x = ev.event.position.x - ws.side_grab;
                let w = if ws.on_the_right(panel) {
                    ev.bounds.right() - x
                } else {
                    x - ev.bounds.left()
                };
                let area = f32::from(ev.bounds.size.width);
                ws.drag_side(panel, f32::from(w) - W / 2.0, area, window, cx);
            }),
        )
        .capture_any_mouse_up(cx.listener(|ws, _: &MouseUpEvent, _, cx| ws.handle_let_go(cx)))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|ws, _: &MouseUpEvent, _, cx| ws.handle_let_go(cx)),
        )
    }

    fn on_the_right(&self, panel: Panel) -> bool {
        match panel {
            Panel::Sessions => self.sidebar_right,
            Panel::Files(_) => !self.files_left,
            Panel::Tabs => false,
        }
    }

    /// The session list and the Files panel of strip `s` are on the same side of the tab.
    fn both_on_one_side(&self, s: usize) -> bool {
        s == MAIN_STRIP && self.sidebar_right != self.files_left
    }

    /// The strip beside `panel`, which is open.
    pub(super) fn side_handle(
        &self,
        panel: Panel,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let name = match panel {
            Panel::Sessions => "side-handle-sessions",
            Panel::Files(_) => "side-handle-files",
            Panel::Tabs => "side-handle-tabs",
        };
        div()
            .id(name)
            .debug_selector(move || name.into())
            .group(name)
            .relative()
            .w(px(W))
            .h_full()
            .flex_none()
            .bg(c(color::APP))
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(3.0))
                    .w(px(1.0))
                    .bg(c(color::SEPARATOR))
                    .group_hover(name, |s| s.bg(c(color::SEPARATOR_STRONG))),
            )
            .on_any_mouse_down(cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                window.prevent_default();
                (ws.arrow_press, ws.side_grab) = (None, px(0.0));
                if ev.button == MouseButton::Left && ev.click_count == 2 {
                    ws.set_side_width(panel, None, cx);
                }
            }))
            .on_drag(HandleDrag(panel), |_, _, _, cx| {
                cx.new(|_| pane_split::NoPreview)
            })
            .tooltip(crate::files_panel::tip(
                tr!("Drag to resize · double-click for the default width"),
                &[],
            ))
    }

    /// The arrow of `panel`, `w` px wide, in the window of strip `s`; while the panel is closed with the line at the
    /// window's edge. A column over the whole height, which takes no mouse itself.
    pub(super) fn side_arrow(
        &self,
        panel: Panel,
        s: usize,
        w: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (name, command, open) = match panel {
            Panel::Sessions => ("side-arrow-sessions", "a-sidebar", self.sidebar_drawn()),
            Panel::Files(_) => ("side-arrow-files", "a-files", self.dock_drawn(s, cx)),
            Panel::Tabs => ("side-arrow-tabs", "a-tabs-side", self.tabs_drawn_at_side()),
        };
        let what = match (panel, open) {
            (Panel::Sessions, true) => tr!("Hide Sessions"),
            (Panel::Sessions, false) => tr!("Show Sessions"),
            (Panel::Files(_), true) => tr!("Hide Files"),
            (Panel::Files(_), false) => tr!("Show Files"),
            (Panel::Tabs, _) => tr!("Tabs as a list at the side"),
        };
        let right = self.on_the_right(panel);
        // It points to where the panel goes.
        let chevron = if open == right {
            "chevron-right"
        } else {
            "chevron-left"
        };
        // Beside the list on the left is its scroll bar, so the target reaches to the other side only.
        let (from, seen) = match (open, right) {
            (true, true) => (w - (TARGET - W) / 2.0, Seen::Middle),
            (true, false) => (w, Seen::Left),
            (false, true) => (0.0, Seen::Right),
            (false, false) => (0.0, Seen::Left),
        };
        let size = self.arrow_size(panel, s, cx);
        let top = self.arrow_top(panel, s, size.height.into(), cx);
        let yields = self.arrow_yields(panel, s, top, size, cx);
        let at = self.arrows_at.clone();
        let place = gpui::canvas(
            move |b, window, cx| {
                let mut at = at.borrow_mut();
                // The arrow's place follows from this one: another frame, which can't be asked for in the middle of one.
                if !at.iter().any(|(p, was, _)| *p == panel && *was == b) {
                    let window = window.window_handle();
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, _| window.refresh());
                    });
                }
                at.retain(|(p, ..)| *p != panel);
                let arrow = gpui::Bounds::new(b.origin + gpui::point(px(0.0), px(top)), size);
                at.push((panel, b, arrow));
            },
            |_, _, _, _| {},
        );
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(size.width)
            .map(|d| {
                if right {
                    d.right(px(from))
                } else {
                    d.left(px(from))
                }
            })
            .child(place.absolute().size_full())
            .when(!open, |d| {
                let line = div().absolute().top_0().bottom_0().w(px(1.0));
                let line = line.bg(c(color::SEPARATOR));
                d.child(if right { line.right_0() } else { line.left_0() })
            })
            .when(!yields, |d| {
                d.child(
                    arrow(name, what, chevron, seen, size)
                        .top(px(top))
                        .debug_selector(move || name.into())
                        .on_any_mouse_down(cx.listener(
                            move |ws, ev: &MouseDownEvent, window, _| {
                                window.prevent_default();
                                ws.arrow_press = (ev.button == MouseButton::Left)
                                    .then_some((panel, ev.position));
                                // Dragged beside the strip's middle, the panel's edge doesn't jump there.
                                let at = ws.arrows_at.borrow();
                                let column = at.iter().find(|(p, ..)| *p == panel).filter(|_| open);
                                ws.side_grab = column.map_or(px(0.0), |(_, b, _)| {
                                    let strip = match right {
                                        true => b.center().x,
                                        false => b.left() + px(W / 2.0),
                                    };
                                    ev.position.x - strip
                                });
                            },
                        ))
                        .on_drag(HandleDrag(panel), |_, _, _, cx| {
                            cx.new(|_| pane_split::NoPreview)
                        })
                        .on_click(cx.listener(move |ws, _, _, cx| ws.arrow_clicked(panel, cx)))
                        .tooltip(crate::files_panel::tip(
                            what,
                            crate::keybinds::short_caps(command),
                        )),
                )
            })
    }

    /// How much of what is there the arrow of `panel` takes. A closed panel's lies over the tab: a terminal, which has text
    /// up to 8 px from its edge, and a remote desktop keep all but the strip. Pages and lists of files end before it.
    fn arrow_size(&self, panel: Panel, s: usize, cx: &App) -> gpui::Size<gpui::Pixels> {
        let open = match panel {
            Panel::Sessions => self.sidebar_drawn(),
            Panel::Files(_) => self.dock_drawn(s, cx),
            Panel::Tabs => self.tabs_drawn_at_side(),
        };
        // The Files panel is between the tab and that edge.
        let over_files = self.both_on_one_side(s) && self.dock_drawn(s, cx);
        if !open && !over_files && self.has_whole_width(s) {
            gpui::size(px(W), px(TALL))
        } else {
            gpui::size(px(TARGET), px(TARGET))
        }
    }

    /// Whether the tab of strip `s` reaches to its edges below the arrows: the size of terminals and remote desktops is the
    /// other side's business.
    fn has_whole_width(&self, s: usize) -> bool {
        matches!(
            self.tabs.get(self.active_of(s)),
            Some(Tab::Terminal(_) | Tab::Cold(_) | Tab::Rdp(_) | Tab::Vnc(_) | Tab::Web(_))
        )
    }

    /// The top of the arrow of `panel`, `h` px high, in its column: in the middle.
    /// Of two arrows at the same edge the one of the Files panel is below the other.
    fn arrow_top(&self, panel: Panel, s: usize, h: f32, cx: &App) -> f32 {
        let at = self.arrows_at.borrow();
        let column = |panel| at.iter().find(|(p, ..)| *p == panel).map(|(_, b, _)| *b);
        let Some(own) = column(panel) else {
            return 0.0;
        };
        let two = s == MAIN_STRIP
            && self.both_on_one_side(s)
            && !self.sidebar_drawn()
            && !self.dock_drawn(s, cx)
            && self.can_have_files(s, cx);
        // Both are over the same tab, and equally high.
        let (middle, slot, h) = match (two, column(Panel::Sessions)) {
            (true, Some(b)) => {
                let slot = if panel == Panel::Sessions {
                    0.0
                } else {
                    h + GAP
                };
                (b.center().y, slot, 2.0 * h + GAP)
            }
            _ => (own.center().y, 0.0, h),
        };
        let top = f32::from(middle) - h / 2.0;
        let own_top = f32::from(own.top());
        let least = own_top.max(0.0);
        let top = top.clamp(least, (f32::from(own.bottom()) - h).max(least)) + slot - own_top;
        // On the left the open list's arrow lies where the one of the hidden Files panel is: this one goes below it.
        let list = at.iter().find(|(p, ..)| *p == Panel::Sessions);
        match list.filter(|_| panel != Panel::Sessions && self.files_left) {
            Some((_, _, list))
                if self.both_on_one_side(s)
                    && self.sidebar_drawn()
                    && !self.dock_drawn(s, cx)
                    && f32::from(list.bottom()) + GAP > own_top + top
                    && f32::from(list.top()) < own_top + top + h =>
            {
                f32::from(list.bottom()) + GAP - own_top
            }
            _ => top,
        }
    }

    /// The mouse is on a terminal's scroll bar, or drags its thumb, and the thumb is under the arrow of `panel`, whose top is
    /// `top`: the arrow is gone until the mouse leaves the bar. Whoever comes to it from the side gets the arrow.
    fn arrow_yields(
        &self,
        panel: Panel,
        s: usize,
        top: f32,
        size: gpui::Size<gpui::Pixels>,
        cx: &App,
    ) -> bool {
        let at = self.arrows_at.borrow();
        let Some((_, column, _)) = at.iter().find(|(p, ..)| *p == panel) else {
            return false;
        };
        let arrow = gpui::Bounds::new(column.origin + gpui::point(px(0.0), px(top)), size);
        matches!(self.tabs.get(self.active_of(s)), Some(Tab::Terminal(t))
            if (t.panes.iter().filter_map(|p| p.view.read(cx).thumb_in_use()))
                .any(|thumb| thumb.intersects(&arrow)))
    }

    fn arrow_clicked(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.arrow_press = None;
        self.toggle_side(panel, cx);
        self.clicked_arrow = true;
    }

    /// After a click on an arrow something else is under the pointer, for example a session: the second press of a
    /// double click is for nothing.
    pub(super) fn drop_second_press(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clicked_arrow |= crate::transfers_pane::take_moved(cx);
        if ev.click_count > 1 && self.clicked_arrow {
            window.prevent_default();
            cx.stop_propagation();
        } else {
            self.clicked_arrow = false;
        }
    }

    /// The mouse button came up, wherever.
    fn handle_let_go(&mut self, cx: &mut Context<Self>) {
        // GPUI calls it a drag after two pixels, and then there is no click.
        if let Some((panel, _)) = self.arrow_press.take()
            && cx.has_active_drag()
        {
            self.arrow_clicked(panel, cx);
        }
        self.settle_side_drag(cx);
    }

    /// How far before their right edges the tab of strip `s` and the Files dock beside it end, so that no scroll bar is
    /// under an arrow. Terminals and remote desktops have the whole width ([`Self::has_whole_width`]).
    pub(super) fn arrow_room(&self, s: usize, cx: &App) -> (f32, f32) {
        let over = (TARGET - W) / 2.0;
        let list = match (s == MAIN_STRIP && self.sidebar_right, self.sidebar_drawn()) {
            (false, _) => 0.0,
            (_, true) => over,
            (_, false) => TARGET,
        };
        let open = self.dock_drawn(s, cx);
        let tab = match (self.has_whole_width(s), open && !self.files_left) {
            (true, _) => 0.0,
            (_, true) => over,
            (_, false) => list,
        };
        // On the left the panel ends at its own handle, whose arrow lies over the tab.
        (tab, if self.files_left { 0.0 } else { list })
    }

    /// Whether `at` is on an arrow of window `win`.
    pub(super) fn on_arrow(arrows: &ArrowsAt, win: WinId, at: gpui::Point<gpui::Pixels>) -> bool {
        (arrows.borrow().iter()).any(|(p, _, arrow)| {
            let here = match p {
                Panel::Sessions => win == WinId::MAIN,
                Panel::Files(w) => *w == win,
                Panel::Tabs => false,
            };
            here && arrow.contains(&at)
        })
    }

    /// What strip `s` shows that has transfers under its files, if some are drawn. Files as root lies over its Files panel,
    /// with transfers of its own.
    fn transfers_of(&self, s: usize, cx: &App) -> Option<Transfers> {
        if let Some(Tab::Commander(v)) = self.tabs.get(self.active_of(s)) {
            return (v.read(cx).has_transfers(cx)).then(|| Transfers::Commander(v.clone()));
        }
        let pane = self.dock_pane(s, cx).filter(|_| self.dock_drawn(s, cx))?;
        let files = pane.files.clone()?;
        let root = files.read(cx).root_shown();
        let mut both = [Some(files), root].into_iter().flatten();
        (both.find(|p| p.read(cx).has_transfers(cx))).map(Transfers::Dock)
    }

    /// Why the commands for the transfers do nothing in strip `s`.
    pub(super) fn transfers_blocked(&self, s: usize, cx: &App) -> Option<&'static str> {
        (self.transfers_of(s, cx).is_none()).then(|| tr!("No transfers are shown here"))
    }

    /// "Taller / Shorter transfer list" (`by`), or fold and unfold it.
    pub(super) fn change_transfers(
        &mut self,
        by: Option<f32>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        fn change<V: crate::transfers_pane::Host>(v: &mut V, by: Option<f32>, cx: &mut Context<V>) {
            match by {
                Some(by) => crate::transfers_pane::step(v, by, cx),
                None => crate::transfers_pane::toggle(v, cx),
            }
        }
        match self.transfers_of(self.strip_in(window), cx) {
            Some(Transfers::Dock(p)) => p.update(cx, |p, cx| change(p, by, cx)),
            Some(Transfers::Commander(v)) => v.update(cx, |v, cx| change(v, by, cx)),
            None => {
                let why = tr!("No transfers are shown here");
                self.push_hint(why.to_string(), cx);
                cx.notify();
            }
        }
    }

    fn toggle_side(&mut self, panel: Panel, cx: &mut Context<Self>) {
        match panel {
            Panel::Sessions => self.toggle_sidebar(cx),
            Panel::Tabs => self.set_tabs_side(!self.tabs_side, cx),
            Panel::Files(win) => {
                if let Some(s) = self.strip_ix(win) {
                    self.toggle_files(s, cx);
                }
            }
        }
    }

    fn side_open(&self, panel: Panel, cx: &App) -> bool {
        match panel {
            Panel::Sessions => self.sidebar_open,
            Panel::Tabs => self.tabs_side,
            Panel::Files(win) => (self.strip_ix(win)).is_some_and(|s| self.dock_visible(s, cx)),
        }
    }

    fn side_width(&mut self, panel: Panel) -> &mut Option<f32> {
        match panel {
            Panel::Sessions => &mut self.sidebar_width,
            Panel::Files(_) => &mut self.files_width,
            Panel::Tabs => &mut self.tabs_width,
        }
    }

    pub(super) fn set_side_width(&mut self, panel: Panel, w: Option<f32>, cx: &mut Context<Self>) {
        *self.side_width(panel) = w;
        self.save_settings();
        cx.notify();
    }

    /// The handle is dragged to where `panel` is `w` px wide in a row of `area` px.
    fn drag_side(
        &mut self,
        panel: Panel,
        w: f32,
        area: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.side_drag.as_ref().is_none_or(|d| d.panel != panel) {
            self.settle_side_drag(cx);
            let open = self.side_open(panel, cx);
            self.side_drag = Some(SideDrag {
                panel,
                was_open: open,
                open,
                before: *self.side_width(panel),
            });
            self.hold_all(true, cx);
        }
        let (least, fits) = match panel {
            Panel::Sessions => (sidebar_size::MIN, self.sidebar_fits(w, window)),
            Panel::Files(_) => (
                files_auto::dock_least(area),
                files_auto::dock_width(area, Some(w)),
            ),
            Panel::Tabs => (
                tab_list::MIN,
                tab_list::width_in(window.viewport_size().width.into(), Some(w)),
            ),
        };
        let open = w >= least / 2.0;
        let mut changed = false;
        if let Some(d) = self.side_drag.as_mut() {
            changed = std::mem::replace(&mut d.open, open) != open;
        }
        let to = Some(fits.round());
        if open && *self.side_width(panel) != to {
            *self.side_width(panel) = to;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Ends a drag of a handle: the panel is open or closed as it is drawn, the width is saved, and the terminals take
    /// their final size.
    pub(super) fn settle_side_drag(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.side_drag.take() else {
            return;
        };
        if !d.open {
            *self.side_width(d.panel) = d.before;
        }
        if d.open != d.was_open && self.side_open(d.panel, cx) != d.open {
            self.toggle_side(d.panel, cx);
        }
        self.hold_all(false, cx);
        self.save_settings();
        cx.notify();
    }

    /// A drag whose end no handler saw (the button came up in another program): looked at when a window draws.
    pub(super) fn end_lost_side_drag(&mut self, cx: &mut Context<Self>) {
        if self.side_drag.is_some() && !cx.has_active_drag() {
            let ws = cx.weak_entity();
            App::defer(cx, move |cx| {
                let _ = ws.update(cx, |ws, cx| ws.settle_side_drag(cx));
            });
        }
    }

    /// "Widen / Narrow the Files panel". A hidden one is shown first, so the step is seen.
    pub(super) fn step_files(&mut self, by: f32, window: &Window, cx: &mut Context<Self>) {
        let s = self.strip_in(window);
        if !self.dock_visible(s, cx) {
            self.toggle_files(s, cx);
        }
        let area = self.tab_area(window);
        let now = files_auto::dock_width(area, self.files_width);
        let to = files_auto::dock_width(area, Some(now + by)).round();
        self.set_side_width(self.files_panel(s), Some(to), cx);
    }

    fn hold_all(&mut self, hold: bool, cx: &mut Context<Self>) {
        for i in 0..self.tabs.len() {
            self.hold_tab(i, hold, cx);
        }
    }

    /// View > Sessions sidebar, its shortcut, and the arrow of its handle.
    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.panel_closes(vec![WinId::MAIN]);
        // Issue #212 item 6: the next start opens the same way.
        self.save_settings();
        cx.notify();
    }
}
