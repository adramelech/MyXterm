//! Issue #342 step 2b (TAB_DETACH_342 §5.2, §7.3, §9): a terminal tab moves into a window of its own and back.
//!
//! The workspace (the hub) keeps owning every tab. A detached window's root is a [`TabWindow`], which draws the hub;
//! the hub draws the strip of the window it is drawn in. A move takes the `Tab` value out of one strip and puts it in
//! another: the same terminal views, sessions, PTYs and SSH channels, so nothing reconnects.
//!
//! Order of a move (Fable M2, M5): the moved panes leave the source window while it still shows them, the tab
//! changes strip, and the source window shows its neighbour, so nothing there keeps the moved tab's focus (M4).
//! The new window is opened after the hub's update has ended (`cx.defer`: opening a window draws it at once, and the
//! hub can't be drawn while it is being updated); then the panes enter it, it takes the focus and comes forward. If
//! the window can't be opened, the tab goes back where it was.

use super::strips::{MAIN_STRIP, Strip, WinId};
use super::*;
use gpui::{AnyWindowHandle, Bounds, Pixels, WindowBounds, WindowOptions};

/// The root view of a detached window: it draws the hub, which shows this window's strip.
pub(crate) struct TabWindow {
    hub: Entity<Workspace>,
    _subs: Vec<Subscription>,
}

impl TabWindow {
    pub(super) fn new(
        hub: Entity<Workspace>,
        win: WinId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let here = window.window_handle();
        let focus = cx.focus_handle();
        // Before the first frame: the window draws its strip from that frame on.
        hub.update(cx, |ws, _| ws.bind_strip_window(win, here, focus));
        crate::platform::match_title_bar(window, crate::theme::theme().is_dark());
        let mut subs = Vec::new();
        // As in the main window: leaving the window ends a two-step include; coming back is when an edited file's
        // save is noticed (SFTP-006). A key press in this window ends a two-step include too.
        subs.push(
            cx.observe_window_activation(window, move |this, window, cx| {
                let active = window.is_window_active();
                this.hub.update(cx, |ws, cx| {
                    ws.drop_active(win, active);
                    ws.tray_active(win, active);
                    if active {
                        crate::secret_copy::in_front(cx);
                        ws.sync_alerts(true, cx);
                        ws.check_all_edits(cx);
                    } else {
                        ws.disarm(cx);
                        ws.keys_stop(cx);
                    }
                });
            }),
        );
        subs.push(cx.observe_keystrokes(move |this, _, window, cx| {
            if window.window_handle() == here {
                this.hub.update(cx, |ws, cx| ws.disarm(cx));
            }
        }));
        subs.push(cx.observe_window_bounds(window, move |this, window, cx| {
            this.hub
                .update(cx, |ws, cx| ws.strip_moved(win, window, cx));
        }));
        subs.push(
            cx.observe_window_visibility(window, move |this, seen, window, cx| {
                if seen.is_visible() {
                    this.hub
                        .update(cx, |ws, cx| ws.strip_moved(win, window, cx));
                }
            }),
        );
        let appearance = window.observe_window_appearance(|window, _| {
            crate::platform::match_title_bar(window, crate::theme::theme().is_dark());
            window.refresh();
        });
        subs.push(appearance);
        // The window's own close button: closing it closes its tabs, asking first when any holds a live session.
        let h = hub.clone();
        window.on_window_should_close(cx, move |window, cx| {
            h.update(cx, |ws, cx| ws.detached_should_close(win, window, cx))
        });
        // Fable M-4: a window that goes away any other way leaves no strip behind: its tabs go to the main window.
        cx.on_release(move |this, cx| {
            this.hub.update(cx, |ws, cx| ws.window_gone(win, here, cx));
        })
        .detach();
        Self { hub, _subs: subs }
    }
}

impl Render for TabWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::share_lock::begin();
        div().size_full().child(self.hub.clone())
    }
}

/// Why a tab can't go to another window: only terminal tabs move in this version, also those not connected yet.
pub(crate) fn terminal_only() -> &'static str {
    tr!(
        ctx = "tab menu",
        "Only terminal tabs can move to another window"
    )
}

/// Why "Move tab to main window" is greyed in the main window.
pub(crate) fn in_main_already() -> &'static str {
    tr!(ctx = "tab menu", "This tab is already in the main window")
}

/// Why "Move tab to new window" is greyed for the only tab of a detached window.
pub(crate) fn already_alone() -> &'static str {
    tr!(ctx = "tab menu", "This tab already has a window of its own")
}

/// Where a new window for a tab of `src` (screen coordinates) opens: the same size, 32 px down and right, inside
/// `visible` (the visible area of the display `src` is on), so it is always on a monitor that is there (REG-049).
/// Never smaller than the window minimum and never larger than the display.
pub(crate) fn detached_bounds(
    src: Bounds<Pixels>,
    visible: Option<Bounds<Pixels>>,
) -> Bounds<Pixels> {
    const STEP: f32 = 32.0;
    on_display(
        Bounds::new(src.origin + gpui::point(px(STEP), px(STEP)), src.size),
        visible,
    )
}

/// `b`, never smaller than the window minimum, inside `visible`.
fn on_display(b: Bounds<Pixels>, visible: Option<Bounds<Pixels>>) -> Bounds<Pixels> {
    let (min_w, min_h) = crate::window_geometry::MIN_SIZE;
    let mut w = f32::from(b.size.width).max(min_w);
    let mut h = f32::from(b.size.height).max(min_h);
    let mut x = f32::from(b.origin.x);
    let mut y = f32::from(b.origin.y);
    if let Some(v) = visible {
        let (vx, vy) = (f32::from(v.origin.x), f32::from(v.origin.y));
        let (vw, vh) = (f32::from(v.size.width), f32::from(v.size.height));
        w = w.min(vw);
        h = h.min(vh);
        x = x.clamp(vx, vx + vw - w);
        y = y.clamp(vy, vy + vh - h);
    }
    Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(w), px(h)))
}

#[cfg(test)]
pub(super) mod hooks {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    thread_local! {
        /// Tests: the next detached window fails to open (Fable M2: the tab goes back where it was).
        pub(crate) static FAIL_NEXT_WINDOW: Cell<bool> = const { Cell::new(false) };
        /// Tests: how many times the workspace drew each window (Fable M-7: idle and output draw nothing extra).
        static RENDERS: RefCell<HashMap<gpui::WindowId, usize>> = RefCell::new(HashMap::new());
    }

    pub(crate) fn count_render(window: &gpui::Window) {
        let id = window.window_handle().window_id();
        RENDERS.with(|r| *r.borrow_mut().entry(id).or_default() += 1);
    }

    pub(crate) fn renders(id: gpui::WindowId) -> usize {
        RENDERS.with(|r| r.borrow().get(&id).copied().unwrap_or(0))
    }
}
#[cfg(test)]
use hooks::FAIL_NEXT_WINDOW;

impl Workspace {
    /// Why tab `i` can't move to another window now, if it can't.
    pub(super) fn window_move_blocked(&self, i: usize) -> Option<&'static str> {
        match self.tabs.get(i) {
            Some(Tab::Terminal(_) | Tab::Cold(_)) => self.move_blocked(),
            _ => Some(terminal_only()),
        }
    }

    /// Why "Move tab to new window" can't act on tab `i`, if it can't.
    pub(super) fn new_window_blocked(&self, i: usize) -> Option<&'static str> {
        self.window_move_blocked(i)
            .or_else(|| (!self.stays_beside(i)).then(terminal_only))
            .or_else(|| {
                let s = self.strip_of(i);
                (s != MAIN_STRIP && self.strip_range(s).len() == 1).then(already_alone)
            })
    }

    /// The detached window drawing `win` is open: its handle and root focus (from `TabWindow::new`).
    fn bind_strip_window(&mut self, win: WinId, handle: AnyWindowHandle, focus: FocusHandle) {
        if let Some(s) = self.strip_ix(win) {
            self.strips[s].handle = Some(handle);
            self.strips[s].focus = Some(focus);
        }
    }

    /// The window that shows `id` (a terminal pane or its Files panel): its strip's window. Everything else is in the
    /// main window. Pane events are handled in the pane's own window (hub_route.rs).
    pub(super) fn window_for(&self, id: gpui::EntityId) -> AnyWindowHandle {
        // The Command history sheet is handled where it is drawn (Fable M-1).
        if self
            .history_sheet
            .as_ref()
            .is_some_and(|(h, _)| h.entity_id() == id)
            && let Some(h) = self
                .strip_ix(self.history_win)
                .and_then(|s| self.strips[s].handle)
        {
            return h;
        }
        // A list that floats over a detached window gives the keyboard back, and opens its tab, there.
        let floating = [
            self.sheet.as_ref().map(|n| (n.win, n.view.entity_id())),
            self.containers
                .as_ref()
                .map(|p| (p.win, p.panel.entity_id())),
            self.tmux_pick
                .as_ref()
                .map(|p| (p.win, p.picker.entity_id())),
            self.paste_pick
                .as_ref()
                .map(|p| (p.win, p.picker.entity_id())),
            self.server_pick
                .as_ref()
                .map(|p| (p.win, p.picker.entity_id())),
            self.conn_details
                .as_ref()
                .map(|p| (p.win, p.panel.entity_id())),
            self.teams
                .ask
                .as_ref()
                .map(|p| (p.win, p.sheet.entity_id())),
        ];
        if let Some((win, _)) = floating.into_iter().flatten().find(|(_, e)| *e == id)
            && let Some(h) = self.strip_ix(win).and_then(|s| self.strips[s].handle)
        {
            return h;
        }
        if (self.snip.sheet.as_ref()).is_some_and(|(h, _)| h.entity_id() == id)
            && let Some(h) = self
                .strip_ix(self.snip.win)
                .and_then(|s| self.strips[s].handle)
        {
            return h;
        }
        for s in 1..self.strips.len() {
            let Some(h) = self.strips[s].handle else {
                continue;
            };
            let shows = self.tabs[self.strip_range(s)].iter().any(|t| match t {
                Tab::Terminal(t) => t.panes.iter().any(|p| {
                    p.view.entity_id() == id
                        || p.files.as_ref().is_some_and(|f| f.entity_id() == id)
                }),
                _ => false,
            });
            if shows {
                return h;
            }
        }
        self.main
    }

    /// `f` runs after the current effects in the window of strip `win` (the main window if that one closed).
    pub(super) fn in_strip(
        &self,
        win: WinId,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        let handle = self
            .strip_ix(win)
            .and_then(|s| self.strips[s].handle)
            .unwrap_or(self.main);
        let ws = cx.weak_entity();
        App::defer(cx, move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| f(ws, window, cx))
            });
        });
    }

    /// Takes tab `i` out of its strip; the strip's active tab stays the one it was (or its neighbour).
    pub(super) fn take_tab(&mut self, i: usize) -> Tab {
        let s = self.strip_of(i);
        let at = i - self.strip_start(s);
        let pos = self.active_pos(s);
        let tab = self.remove_tab(i);
        if pos > at {
            self.set_active_pos(s, pos - 1);
        }
        self.tab_bounds.borrow_mut().remove(&tab.key());
        tab
    }

    /// The panes of tab `i` are about to be shown by another window (M5 `leave`, in the window that shows them).
    pub(super) fn leave_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(t)) = self.tabs.get(i) {
            for p in &t.panes {
                p.view.update(cx, |v, cx| v.leave_window(cx));
            }
        }
    }

    /// The panes of tab `i` are now shown by `window` (M5 `enter`).
    pub(super) fn enter_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(t)) = self.tabs.get(i) {
            for p in &t.panes {
                p.view.update(cx, |v, cx| v.enter_window(window, cx));
            }
        }
    }

    /// Whether `window`'s keyboard is in one of tab `i`'s panes.
    fn focus_in_tab(&self, i: usize, window: &Window, cx: &App) -> bool {
        matches!(self.tabs.get(i), Some(Tab::Terminal(t))
            if t.panes.iter().any(|p| p.view.focus_handle(cx).contains_focused(window, cx)))
    }

    /// "Move tab to new window": terminal tab `i` (asked for in `window`) goes into a new window of its own.
    pub(super) fn move_tab_to_new_window(
        &mut self,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_tab_to_new_window_at(i, None, window, cx)
    }

    /// The same, with the new window's top left corner at `at` of the screen (a tab dragged there).
    pub(super) fn move_tab_to_new_window_at(
        &mut self,
        i: usize,
        at: Option<gpui::Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.new_window_blocked(i) {
            self.info = Some(why.to_owned());
            cx.notify();
            return;
        }
        let s = self.strip_of(i);
        let from = (self.strips[s].win, i - self.strip_start(s));
        let key = self.tabs[i].key();
        self.leave_tab(i, cx);
        self.leave_group_behind(i);
        let tab = self.take_tab(i);
        let win = WinId(self.next_win);
        self.next_win += 1;
        self.strips.push(Strip::new(win, None));
        let ns = self.strips.len() - 1;
        let ti = self.push_tab(ns, tab);
        self.set_active(ns, ti);
        // The source window shows its neighbour and its keyboard goes there (M4: nothing in it keeps the moved
        // tab's focus). It isn't raised.
        let next = self.active_of(s);
        self.activate(next, window, cx);
        debug_assert!(
            !self.focus_in_tab(ti, window, cx),
            "Fable M4: the window a tab left keeps none of its focus"
        );
        let mut display = window.display(cx);
        let bounds = match at {
            None => detached_bounds(
                window.bounds(),
                display.as_ref().map(|d| d.visible_bounds()),
            ),
            Some(at) => {
                let there = cx.displays().into_iter().find(|d| d.bounds().contains(&at));
                display = there.or(display);
                // The size this window has when it isn't maximized: as large as the screen, it can't be "there".
                let size = window.window_bounds().get_bounds().size;
                on_display(
                    Bounds::new(at, size),
                    display.as_ref().map(|d| d.visible_bounds()),
                )
            }
        };
        let display = display.map(|d| d.id());
        let hub = cx.entity();
        App::defer(cx, move |cx| {
            open_detached(hub, win, key, from, bounds, display, cx)
        });
        cx.notify();
    }

    /// The new window for strip `win` couldn't be opened: its tab goes back to where it was (M2: a tab with a live
    /// session is never dropped), and the banner says why.
    fn window_failed(
        &mut self,
        win: WinId,
        key: u64,
        from: (WinId, usize),
        error: String,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tab_index(key) else {
            return;
        };
        let tab = self.take_tab(i);
        if let Some(s) = self.strip_ix(win)
            && self.strip_range(s).is_empty()
        {
            self.remove_strip(s);
        }
        let back = self.strip_ix(from.0).unwrap_or(MAIN_STRIP);
        let at = self.strip_start(back) + from.1;
        self.put_tab(back, at, tab);
        self.settle(back);
        let at = self.tab_index(key).unwrap_or(at);
        self.set_active(back, at);
        self.banner = Some(tr!(
            "Couldn't open a new window ({error}). The tab stayed where it was.",
            error = error
        ));
        let back_win = self.strips[back].win;
        self.in_strip(back_win, cx, move |ws, window, cx| {
            if let Some(i) = ws.tab_index(key) {
                ws.enter_tab(i, window, cx);
                ws.activate(i, window, cx);
            }
        });
        cx.notify();
    }

    /// The new window of strip `win` is open: its panes enter it, it takes the keyboard and comes forward (the move
    /// was an explicit command).
    fn enter_strip(&mut self, win: WinId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.strip_ix(win) else {
            return;
        };
        for i in self.strip_range(s) {
            self.enter_tab(i, window, cx);
        }
        let i = self.active_of(s);
        self.activate(i, window, cx);
        window.activate_window();
        self.strip_moved(win, window, cx);
        cx.notify();
    }

    /// "Move tab to main window": tab `i` of a detached window (asked for in `window`, its window) goes back to the
    /// end of the main window's tabs, which shows it and comes forward. A window left without tabs closes.
    pub(super) fn move_tab_to_main(
        &mut self,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_tab_to_window(i, WinId::MAIN, window, cx)
    }

    /// Tab `i` (of `window`) goes to the end of the tabs of the open window `win`, which shows it and comes forward.
    pub(super) fn move_tab_to_window(
        &mut self,
        i: usize,
        win: WinId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_to_window(i, win, false, window, cx)
    }

    /// `whole`: all tabs of its window go there, so their groups stay as they are.
    fn tab_to_window(
        &mut self,
        i: usize,
        win: WinId,
        whole: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = self.strip_of(i);
        if self.strips[s].win == win || self.strip_ix(win).is_none() {
            return;
        }
        let blocked = self
            .window_move_blocked(i)
            .or_else(|| (win != WinId::MAIN && !self.stays_beside(i)).then(terminal_only));
        if let Some(why) = blocked {
            self.info = Some(why.to_owned());
            cx.notify();
            return;
        }
        let key = self.tabs[i].key();
        self.leave_tab(i, cx);
        if !whole {
            self.leave_group_behind(i);
        }
        let tab = self.take_tab(i);
        let to = self.strip_ix(win).unwrap_or(MAIN_STRIP);
        let at = self.push_tab(to, tab);
        self.set_active(to, at);
        if !self.strip_range(s).is_empty() {
            let next = self.active_of(s);
            self.activate(next, window, cx);
            debug_assert!(
                !self.focus_in_tab(at, window, cx),
                "Fable M4: the window a tab left keeps none of its focus"
            );
        }
        self.in_strip(win, cx, move |ws, window, cx| {
            if let Some(i) = ws.tab_index(key) {
                ws.enter_tab(i, window, cx);
                ws.activate(i, window, cx);
                window.activate_window();
            }
        });
        cx.notify();
    }

    /// Every tab of detached window `win` goes back to the main window (the close sheet's "Move tabs to main
    /// window"); the window then closes.
    pub(super) fn move_window_to_main(
        &mut self,
        win: WinId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.strip_ix(win) else {
            return;
        };
        let keys = self.keys_of(&self.strip_range(s).collect::<Vec<_>>());
        for k in keys {
            if let Some(i) = self.tab_index(k) {
                self.tab_to_window(i, WinId::MAIN, true, window, cx);
            }
        }
    }

    /// The close button of detached window `win`. Nothing live: its tabs close with it. Live sessions: the close
    /// sheet, in that window, with Cancel, "Move tabs to main window" and Close. While a close sheet is open in
    /// another window, the window stays and that one comes forward (Fable M6).
    pub(super) fn detached_should_close(
        &mut self,
        win: WinId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.way_in(app_lock::WayIn::Quit, cx) != app_lock::Pass::Go {
            return false;
        }
        let Some(s) = self.strip_ix(win) else {
            return true;
        };
        if self.sheet_taken_elsewhere(window, cx) || self.pending_close.is_some() {
            return false;
        }
        let tabs: Vec<usize> = self.strip_range(s).collect();
        let keys = self.keys_of(&tabs);
        if self.edits_guard(edit_guard::GuardThen::Close(keys.clone()), window, cx) {
            return false;
        }
        if !self.close_asks(&tabs, cx) {
            for &i in tabs.iter().rev() {
                self.remember_closed_tab(i, cx);
                let gone = self.remove_tab(i);
                self.forget_tab(gone.key());
            }
            if let Some(s) = self.strip_ix(win) {
                self.remove_strip(s);
            }
            cx.notify();
            return true;
        }
        self.menu = None;
        self.pending_disconnect = false;
        self.pending_tmux_kill = false;
        self.pending_quit = false;
        self.pending_pane = None;
        self.pending_close = Some(keys);
        self.pending_window = Some(win);
        self.sheet_win = win;
        self.close_on_confirm = false;
        self.close_on_move = false;
        window.focus(&self.close_focus, cx);
        cx.notify();
        false
    }

    /// Fable M6: the close sheet is one slot. While it is open in another window, a request for it from `window` is
    /// refused (`true`), and the window that holds it comes forward (the request was the user's).
    pub(super) fn sheet_taken_elsewhere(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let here = self.strips[self.strip_in(window)].win;
        if self.pending_close.is_none() || self.sheet_win == here {
            return false;
        }
        // Fable M-4: the slot heals itself. A holder whose window is gone (or not open yet), or whose sheet has
        // nothing left to ask about, doesn't hold it: that sheet goes, as if cancelled.
        let holder = self
            .strip_ix(self.sheet_win)
            .and_then(|s| self.strips[s].handle);
        let Some(h) = holder.filter(|_| self.pending_tabs().is_some()) else {
            self.drop_pending_close();
            self.sheet_win = here;
            return false;
        };
        App::defer(cx, move |cx| {
            let _ = h.update(cx, |_, w, _| w.activate_window());
        });
        true
    }

    /// Tab, arrows and Shift+Tab in the close sheet: the next (`back`: previous) button. Two buttons (Cancel,
    /// Close), or three when closing a detached window (Cancel, Move tabs to main window, Close).
    pub(super) fn close_sheet_step(&mut self, back: bool) {
        if self.pending_window.is_none() {
            self.close_on_confirm = !self.close_on_confirm;
            return;
        }
        let at: u8 = if self.close_on_move {
            1
        } else if self.close_on_confirm {
            2
        } else {
            0
        };
        let next = if back { (at + 2) % 3 } else { (at + 1) % 3 };
        self.close_on_move = next == 1;
        self.close_on_confirm = next == 2;
    }

    /// The close sheet's "Move tabs to main window": nothing closes, the window's tabs go to the main window and the
    /// window closes.
    pub(super) fn close_sheet_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(win) = self.pending_window.take() else {
            return;
        };
        self.pending_close = None;
        self.pending_quit = false;
        self.pending_disconnect = false;
        self.pending_pane = None;
        self.close_on_move = false;
        self.close_on_confirm = false;
        self.move_window_to_main(win, window, cx);
    }

    /// The close sheet opens in `window` (it holds the slot).
    pub(super) fn claim_sheet(&mut self, window: &Window) {
        self.sheet_win = self.strips[self.strip_in(window)].win;
        self.pending_window = None;
        self.pending_tmux_kill = false;
        self.close_on_move = false;
    }

    /// After every change: a detached window left without tabs closes, and each detached window's title follows its
    /// active tab ("PROD · " first for a PROD session, so window switchers show it, design §8.5).
    pub(super) fn sync_windows(&mut self, cx: &mut Context<Self>) {
        let mut s = 1;
        while s < self.strips.len() {
            if self.strip_range(s).is_empty()
                && (self.strips[s].handle.is_some() || self.strip_hidden(s))
            {
                let gone = self.remove_strip(s);
                if let Some(h) = gone.handle {
                    App::defer(cx, move |cx| {
                        let _ = h.update(cx, |_, w, _| w.remove_window());
                    });
                }
                continue;
            }
            let title = self.detached_title(s, cx);
            if self.strips[s].title != title
                && let Some(h) = self.strips[s].handle
            {
                self.strips[s].title = title.clone();
                App::defer(cx, move |cx| {
                    let _ = h.update(cx, |_, w, _| w.set_window_title(&title));
                });
            }
            s += 1;
        }
    }

    /// A dialog only the main window shows (session editor, saved password, the workspace name sheet, the update
    /// sheet, the session tree's dialogs; made there, with the keyboard there, Fable M-1 / R-1, R-4) opened by a
    /// command given in a detached window: the main window comes forward to show it. A dialog
    /// only ever opens on a command, so no background event raises a window this way. Command history and the
    /// open-edits guard are drawn in the window they were asked in.
    pub(super) fn raise_main_for_sheet(&mut self, cx: &mut Context<Self>) {
        let open = self.editor.is_some()
            || self.pw_sheet.is_some()
            || self.moba_sheet.is_some()
            || self.wsp.sheet.is_some()
            || self.upd_sheet.is_some()
            || self.tree.confirm.is_some()
            || self.tree.picker.is_some()
            || self.tree.icon_pick.is_some()
            || self.tree.edit.is_some();
        if open && !self.main_sheet_open && self.strips.len() > 1 {
            let main = self.main;
            // Asked for in the drop-down terminal, another program may be the one in front (TERM-101).
            let dropped = self.drop_has_keyboard();
            if dropped || cx.active_window().is_some_and(|w| w != main) {
                App::defer(cx, move |cx| {
                    if dropped {
                        cx.activate(true);
                    }
                    let _ = main.update(cx, |_, w, _| w.activate_window());
                });
            }
        }
        self.main_sheet_open = open;
    }

    /// The OS title of detached strip `s`.
    fn detached_title(&self, s: usize, cx: &App) -> String {
        // The taskbar and Alt+Tab are in the picture while this screen is shared (SRV-102).
        if crate::share_lock::sharing() {
            return crate::admin::window_title("MyXterm", myxterm_elevation::app_elevated());
        }
        if self.is_locked() {
            return "MyXterm".into(); // l10n: not-ui the app's name
        }
        let Some(tab) = self.tabs.get(self.active_of(s)) else {
            return String::new();
        };
        let prod =
            matches!(tab, Tab::Terminal(t) if t.panes.iter().any(|p| p.guard == Guard::Prod));
        let name = format!(
            "{}{} \u{2014} MyXterm", // l10n: not-ui window title pattern (names only)
            if prod { "PROD \u{b7} " } else { "" }, // l10n: not-ui environment plate text
            self.tab_label(tab, cx)
        );
        crate::admin::window_title(&name, myxterm_elevation::app_elevated())
    }

    /// The root of a detached window (no sidebar, command bar or main-window pages): its tab strip, the active
    /// tab, the Files dock, the status bar, and the sheets, palette and menu it holds.
    pub(super) fn render_detached(
        &mut self,
        s: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        #[cfg(test)]
        hooks::count_render(window);
        let win = self.strips[s].win;
        self.watch_focus(s, window, cx);
        self.settle_tab_drag(cx);
        self.end_lost_side_drag(cx);
        self.keyboard_leaves_panel(win, cx);
        self.sync_menu_checks(s, window, cx);
        let content: Option<gpui::AnyElement> = match self.tabs.get(self.active_of(s)) {
            Some(Tab::Terminal(t)) => Some(self.panes_view(t, cx)),
            Some(Tab::Cold(t)) => Some(self.cold_card(t, window, cx)),
            Some(t) => t.view().map(|v| v.into_any_element()),
            None => None,
        };
        let root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(c(color::TERMINAL))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .font_features(theme::no_ligatures())
            .when_some(self.strips[s].focus.clone(), |d, f| d.track_focus(&f))
            .capture_key_up(|_, _, cx| crate::select_text::key_up(cx))
            .key_context(self.key_context(s));
        crate::select_text::root(self.strips[s].focus.as_ref(), window, cx);
        let edges = self.csd_resize_edges(win, window);
        Self::bind_actions(root, cx)
            .children(self.tab_bar(s, window, cx))
            .child(self.with_tab_list(s, self.with_dock(s, content, window, cx), window, cx))
            .children(self.snippet_bar_row(s, window, cx))
            .child(self.status_bar(window, cx))
            .children(edges)
            .child(self.input_watch())
            .when_some(self.history_sheet_in(win), |d, h| d.child(h))
            .children(self.sheet_in(win))
            .when_some(self.snippet_sheet_in(win), |d, h| d.child(h))
            .when(self.sheet_win == win, |d| d.children(self.close_box(cx)))
            .children(self.edits_guard_box(win, cx))
            .when(self.palette.as_ref().is_some_and(|p| p.win == win), |d| {
                d.children(self.palette_box(window, cx))
            })
            .children(self.tmux_picker_box(win, window))
            .children(self.paste_picker_box(win, window))
            .children(self.server_picker_box(win, window))
            .children(self.containers_box(win, window))
            .children(self.team_question_box(win, window))
            .children(self.conn_details_box(win, window))
            .children(self.scheme_float_box(win, window))
            .children(self.context_menu(s, cx))
            .children(self.arm_clear_layer(cx))
            .children(self.toast_stack(None, cx))
            .children(crate::select_text::menu_box(window, cx))
            .children(crate::share_lock::frame())
            .into_any_element()
    }
}

/// How a window beside the main one is opened.
pub(super) fn detached_options(
    title: String,
    bounds: WindowBounds,
    display: Option<gpui::DisplayId>,
) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        display_id: display,
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: crate::platform::own_title_bar(),
            traffic_light_position: None,
        }),
        window_decorations: (!crate::platform::IS_MAC).then_some(gpui::WindowDecorations::Server),
        window_min_size: Some(gpui::size(
            px(crate::window_geometry::MIN_SIZE.0),
            px(crate::window_geometry::MIN_SIZE.1),
        )),
        app_id: Some(crate::about::APP_ID.into()),
        ..Default::default()
    }
}

/// Opens the window of strip `win` (outside any hub update, Fable M2), then lets the moved tab enter it. On failure
/// the tab goes back to its place in strip `from.0`.
fn open_detached(
    hub: Entity<Workspace>,
    win: WinId,
    key: u64,
    from: (WinId, usize),
    bounds: Bounds<Pixels>,
    display: Option<gpui::DisplayId>,
    cx: &mut App,
) {
    #[cfg(test)]
    if FAIL_NEXT_WINDOW.with(|f| f.replace(false)) {
        hub.update(cx, |ws, cx| {
            ws.window_failed(win, key, from, "test".into(), cx)
        });
        return;
    }
    let title = hub.read(cx).detached_title_of(win, cx);
    let options = detached_options(title, WindowBounds::Windowed(bounds), display);
    let h = hub.clone();
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| TabWindow::new(h, win, window, cx))
    });
    match opened {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, cx| {
                hub.update(cx, |ws, cx| ws.enter_strip(win, window, cx))
            });
        }
        Err(e) => hub.update(cx, |ws, cx| {
            ws.window_failed(win, key, from, e.to_string(), cx)
        }),
    }
}

impl Workspace {
    /// The main window closes after the guard let it (its close button; Fable M-3, one function for both paths):
    /// the end-of-run work runs once, and with tabs in detached windows the app quits, those windows included (the
    /// main window holds the sidebar and the hub's main-window work). Alone, the window's close ends the app as it
    /// always did.
    pub(super) fn main_window_closes(&mut self, cx: &mut Context<Self>) {
        // SRV-001: no port stays open without the window that says so.
        if let Some(page) = self.nettools_page() {
            page.read(cx).stop_servers(cx);
        }
        if self.strips.len() > 1 {
            self.shutdown(cx);
            App::defer(cx, quit_app);
        } else if cx.windows().len() <= 1 + self.monitor_windows(cx) {
            // The windows an RDP desktop has on monitors go with their tab.
            self.shutdown(cx);
        } else {
            // Review 3e S11: the window that serves agents closes among several (pop-out windows that are not tab
            // strips); its requests are cancelled and their records flushed now, as the sheet said, not left to drop
            // order.
            #[cfg(feature = "agents")]
            self.agents_quit();
        }
    }

    fn monitor_windows(&self, cx: &App) -> usize {
        let of = |t: &Tab| match t {
            Tab::Rdp(v) => v.read(cx).monitor_windows(),
            _ => 0,
        };
        self.tabs.iter().map(of).sum()
    }

    /// The Command history sheet, when window `win` draws it.
    pub(super) fn history_sheet_in(
        &self,
        win: WinId,
    ) -> Option<Entity<crate::cmd_history::HistorySheet>> {
        self.history_sheet
            .as_ref()
            .filter(|_| self.history_win == win)
            .map(|(h, _)| h.clone())
    }

    /// The snippet sheet, when window `win` draws it.
    pub(super) fn snippet_sheet_in(
        &self,
        win: WinId,
    ) -> Option<Entity<crate::snippet_sheet::SnippetSheet>> {
        (self.snip.sheet.as_ref())
            .filter(|_| self.snip.win == win)
            .map(|(h, _)| h.clone())
    }

    /// Removes strip `s` (its window closed or is closing). What that window held goes with it (Fable M-4): its
    /// palette, tab menu, close sheet, Command history and open-edits guard, as if cancelled.
    fn remove_strip(&mut self, s: usize) -> Strip {
        let gone = self.strips.remove(s);
        self.drop_floating_in(gone.win);
        gone
    }

    /// What floats in window `win` goes, as if cancelled: it closed (Fable M-4), or was hidden (TERM-101).
    pub(super) fn drop_floating_in(&mut self, win: WinId) {
        if self.palette.as_ref().is_some_and(|p| p.win == win) {
            self.palette = None;
        }
        if self.menu.as_ref().is_some_and(|m| m.win == win) {
            self.menu = None;
        }
        if self.sheet_win == win || self.pending_window == Some(win) {
            // The sheet that window drew, or one about closing it: nothing is left to ask there.
            self.drop_pending_close();
            self.sheet_win = WinId::MAIN;
        }
        if self.sheet.as_ref().is_some_and(|n| n.win == win) {
            self.sheet = None;
        }
        if self.history_win == win {
            self.history_sheet = None;
            self.history_win = WinId::MAIN;
        }
        if self.snip.win == win {
            self.snip.sheet = None;
            self.snip.win = WinId::MAIN;
        }
        if self.edits_guard_in(win) {
            self.edits_guard = None;
        }
    }

    /// Fable M-4: the window of strip `win` went away without its own close handler finishing (a platform close,
    /// `remove_window`). Its tabs go to the end of the main window's strip, the same tabs with the same sessions,
    /// and the strip goes with what it held. Nothing to do after an ordinary close (its strip is gone already).
    /// Nothing either when the strip has another window by now, or waits for one (the hidden drop-down terminal).
    pub(super) fn window_gone(
        &mut self,
        win: WinId,
        here: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if (self.strip_ix(win)).is_some_and(|s| self.strips[s].handle == Some(here)) {
            self.strip_to_main(win, cx);
        }
    }

    /// The tabs of window `win` go to the end of the main window's strip, behind the one shown there, and their own
    /// strip goes.
    pub(super) fn strip_to_main(&mut self, win: WinId, cx: &mut Context<Self>) {
        let Some(s) = self.strip_ix(win) else {
            return;
        };
        let keys = self.keys_of(&self.strip_range(s).collect::<Vec<_>>());
        for &k in &keys {
            if let Some(i) = self.tab_index(k) {
                self.leave_tab(i, cx);
                let tab = self.take_tab(i);
                self.push_tab(MAIN_STRIP, tab);
            }
        }
        if let Some(s) = self.strip_ix(win) {
            self.remove_strip(s);
        }
        self.in_main(cx, move |ws, window, cx| {
            for k in &keys {
                if let Some(i) = ws.tab_index(*k) {
                    ws.enter_tab(i, window, cx);
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    /// Fable R-1: whether a dialog only the main window draws (session editor, saved password, workspace name
    /// sheet, the session tree's inline name field, confirmation, move and icon pickers) was asked for in a detached
    /// window. Such a dialog is then made in the main window instead (`in_main`, with that window's `Window`, so its
    /// keyboard is there; the main window comes forward, `raise_main_for_sheet`): never a field drawn in one window
    /// with the keyboard in another, where the typing would reach that window's session.
    pub(super) fn asked_elsewhere(&self, window: &Window) -> bool {
        window.window_handle() != self.main
    }

    /// The palette and the tab menu are one slot each. Opened in window `here` while another window shows one,
    /// that one closes and its window's keyboard goes back to its active tab (Fable M-2: it never stays on a
    /// palette input or menu that window no longer draws).
    pub(super) fn drop_floating_elsewhere(&mut self, here: WinId, cx: &mut Context<Self>) {
        let mut back = Vec::new();
        if let Some(p) = self.palette.as_ref().filter(|p| p.win != here) {
            back.push(p.win);
            self.palette = None;
        }
        if let Some(m) = self.menu.as_ref().filter(|m| m.win != here) {
            back.push(m.win);
            self.menu = None;
        }
        back.dedup();
        for w in back {
            self.in_strip(w, cx, |ws, window, cx| ws.refocus_active(window, cx));
        }
    }

    /// Fable M-2: a detached window's keyboard is always on something it draws. A close sheet that went away under
    /// it leaves its focus on the sheet's button: back to the active tab (what the main window does with
    /// `close_refocus`). Any other focus that changed is looked at once, right after the frame that saw it: if it didn't
    /// draw it (a dialog that closed in another window, a handle of another window), the active tab gets it. Keys
    /// and actions then reach this window's workspace again; nothing runs while the window is idle.
    fn watch_focus(&mut self, s: usize, window: &mut Window, cx: &mut Context<Self>) {
        let win = self.strips[s].win;
        if self.close_focus.is_focused(window)
            && (self.sheet_win != win || self.pending_close.is_none())
        {
            self.refocus_active(window, cx);
        }
        let now = window.focused(cx);
        let seen = self.strips[s].seen_focus.as_ref().and_then(|w| w.upgrade());
        // Fable R-2: no focus at all (the focused dialog went away, from another window) is looked at every time:
        // the window's actions and keys would reach nothing.
        if now == seen && now.is_some() {
            return;
        }
        self.strips[s].seen_focus = now.as_ref().map(FocusHandle::downgrade);
        // Deferred effects run once the frame being drawn now is done.
        let hub = cx.weak_entity();
        let here = window.window_handle();
        App::defer(cx, move |cx| {
            let _ = here.update(cx, |_, window, cx| {
                hub.update(cx, |ws, cx| ws.repair_focus(win, window, cx))
            });
        });
    }

    /// See [`Self::watch_focus`]: after a frame of the window of strip `win`, its keyboard goes to its active tab
    /// unless the frame drew what has it.
    fn repair_focus(&mut self, win: WinId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.strip_ix(win) else {
            return;
        };
        if self.strips[s].handle != Some(window.window_handle()) {
            return;
        }
        let Some(root) = self.strips[s].focus.clone() else {
            return;
        };
        if window
            .focused(cx)
            .is_some_and(|f| root.contains(&f, window))
        {
            return;
        }
        self.refocus_active(window, cx);
    }

    /// The OS title for detached strip `win` (empty while it has no tab).
    pub(super) fn detached_title_of(&self, win: WinId, cx: &App) -> String {
        self.strip_ix(win)
            .map(|s| self.detached_title(s, cx))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(w), px(h)))
    }

    /// REG-049: a new window is always inside the visible area of the source window's display, whatever its size and
    /// wherever that display is (negative coordinates included).
    #[test]
    fn a_new_window_opens_on_the_source_display() {
        // Room: 32 px down and right, the same size.
        assert_eq!(
            detached_bounds(
                b(100.0, 100.0, 800.0, 600.0),
                Some(b(0.0, 0.0, 1920.0, 1080.0))
            ),
            b(132.0, 132.0, 800.0, 600.0)
        );
        // A maximized source: the same size fits only where the source is.
        assert_eq!(
            detached_bounds(
                b(0.0, 25.0, 1920.0, 1055.0),
                Some(b(0.0, 25.0, 1920.0, 1055.0))
            ),
            b(0.0, 25.0, 1920.0, 1055.0)
        );
        // A display left of the primary one.
        let r = detached_bounds(
            b(-1900.0, 50.0, 1000.0, 700.0),
            Some(b(-1920.0, 0.0, 1920.0, 1080.0)),
        );
        assert_eq!(r, b(-1868.0, 82.0, 1000.0, 700.0));
        // A source partly off its display comes fully onto it.
        let r = detached_bounds(
            b(1500.0, 900.0, 800.0, 600.0),
            Some(b(0.0, 0.0, 1920.0, 1080.0)),
        );
        assert_eq!(r, b(1120.0, 480.0, 800.0, 600.0));
        // Never below the window minimum, never above the display.
        let r = detached_bounds(b(10.0, 10.0, 100.0, 100.0), Some(b(0.0, 0.0, 400.0, 250.0)));
        assert_eq!(r, b(0.0, 0.0, 400.0, 250.0));
        // No display known: 32 px from the source, at least the minimum.
        let r = detached_bounds(b(10.0, 10.0, 100.0, 100.0), None);
        let (mw, mh) = crate::window_geometry::MIN_SIZE;
        assert_eq!(r, b(42.0, 42.0, mw, mh));
    }
}

#[cfg(test)]
pub(super) mod ui_tests {
    use super::super::admin_ui_tests::local_pane;
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use myxterm_terminal::{NoControl, Stream, StreamSpec};
    use std::io::Read;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// The remote end of a scripted session: what the test sends is what the terminal reads.
    pub(in crate::workspace) struct Script(
        pub(in crate::workspace) Receiver<Vec<u8>>,
        pub(in crate::workspace) Vec<u8>,
    );

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(b) => self.1 = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = buf.len().min(self.1.len());
            buf[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }

    /// `f` in the main window. (`update_in` runs in the window that drew the workspace last, which is a detached one
    /// once there is one.)
    pub(in crate::workspace) fn in_main_window<R>(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        cx.update(|window, app| ws.update(app, |ws, cx| f(ws, window, cx)))
    }

    struct Scripted {
        ti: usize,
        view: Entity<TerminalView>,
        tx: Sender<Vec<u8>>,
        /// How many times the session's stream was opened.
        opened: Arc<AtomicUsize>,
        /// Every byte the terminal sent to the session (what was typed into it).
        written: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    /// The session's input side: keeps every byte.
    pub(in crate::workspace) struct Capture(
        pub(in crate::workspace) Arc<std::sync::Mutex<Vec<u8>>>,
    );

    impl std::io::Write for Capture {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("capture").extend_from_slice(b);
            Ok(b.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A terminal tab in the main window whose session reads what the test sends; active and focused.
    fn scripted_tab(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Scripted {
        let (tx, rx) = channel::<Vec<u8>>();
        let opened = Arc::new(AtomicUsize::new(0));
        let o = opened.clone();
        let written = Arc::new(std::sync::Mutex::new(Vec::new()));
        let w = written.clone();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                o.fetch_add(1, Ordering::SeqCst);
                Ok(Stream {
                    reader: Box::new(Script(rx, Vec::new())),
                    writer: Box::new(Capture(w)),
                    control: Arc::new(NoControl),
                    banner: None,
                })
            }),
        };
        let (ti, view) = in_main_window(ws, cx, |ws, window, cx| {
            let identity = Identity::Local {
                shell: "cmd".into(),
            };
            let view = TerminalView::open_stream(spec, identity, cx).expect("view");
            let pane = ws.wire_pane(view.clone(), None, window, cx);
            let uid = next_tab_uid(cx);
            let ti = ws.push_tab(
                MAIN_STRIP,
                Tab::Terminal(TermTab::new(uid, vec![pane], 0, Layout::Columns)),
            );
            ws.activate(ti, window, cx);
            (ti, view)
        });
        cx.run_until_parked();
        Scripted {
            ti,
            view,
            tx,
            opened,
            written,
        }
    }

    /// A terminal tab of one parked local pane (it never ends), active.
    fn quiet_tab(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> (usize, Entity<TerminalView>) {
        let r = in_main_window(ws, cx, |ws, window, cx| {
            let pane = local_pane(ws, false, window, cx);
            let view = pane.view.clone();
            let uid = next_tab_uid(cx);
            let ti = ws.push_tab(
                MAIN_STRIP,
                Tab::Terminal(TermTab::new(uid, vec![pane], 0, Layout::Columns)),
            );
            ws.activate(ti, window, cx);
            (ti, view)
        });
        cx.run_until_parked();
        r
    }

    /// The terminal's text once it shows `want` (the session's reader runs on its own thread).
    fn wait_for(v: &Entity<TerminalView>, want: &str, cx: &mut VisualTestContext) -> String {
        for _ in 0..300 {
            cx.run_until_parked();
            let t = v.read_with(cx, |v, _| v.text_for_test());
            if t.contains(want) {
                return t;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the terminal never showed {want:?}");
    }

    /// Where the tab holding `v` is: (index, strip).
    fn place(
        ws: &Entity<Workspace>,
        v: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> (usize, usize) {
        ws.read_with(cx, |ws, _| {
            let i = ws
                .tabs
                .iter()
                .position(
                    |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == v)),
                )
                .expect("the tab is open");
            (i, ws.strip_of(i))
        })
    }

    fn handle_of(ws: &Entity<Workspace>, s: usize, cx: &mut VisualTestContext) -> AnyWindowHandle {
        ws.read_with(cx, |ws, _| ws.strips[s].handle.expect("the window is open"))
    }

    /// Whether `v` has the keyboard in window `w`.
    fn focused_in(
        v: &Entity<TerminalView>,
        w: AnyWindowHandle,
        cx: &mut VisualTestContext,
    ) -> bool {
        cx.cx.update(|app| {
            w.update(app, |_, window, app| v.focus_handle(app).is_focused(window))
                .expect("window")
        })
    }

    fn windows(cx: &mut VisualTestContext) -> usize {
        cx.cx.update(|app| app.windows().len())
    }

    #[test]
    fn a_taken_port_leads_to_the_program_that_holds_it() {
        in_profile("workspace::tab_window::ui_tests::who_holds_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_taken_port_leads_to_the_program_that_holds_it"]
    fn who_holds_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        cx.executor().allow_parking();
        in_main_window(&ws, cx, |ws, w, cx| ws.open_tunnels(w, cx));
        let page = ws.read_with(cx, |ws, _| ws.tunnels.clone().expect("the page"));
        page.update(cx, |_, cx| {
            cx.emit(crate::tunnels_view::TunnelsEvent::WhoHolds(8080))
        });
        cx.run_until_parked();
        let asked = ws.read_with(cx, |ws, cx| match ws.tabs.get(ws.active_of(MAIN_STRIP)) {
            Some(Tab::NetTools(v)) => v.read(cx).asks_for_port(cx),
            _ => None,
        });
        assert_eq!(asked.as_deref(), Some("8080"));
    }

    #[test]
    fn a_tab_is_dragged_out_and_back() {
        in_profile("workspace::tab_window::ui_tests::drag_out_child");
    }

    /// Issue #342 step 3: a tab released outside its window opens in one of its own there, released over another
    /// window it goes to that one, and "New window" in the strip does it inside a maximized window. A slip over the
    /// edge, Escape, and the only tab of its window move nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_tab_is_dragged_out_and_back"]
    fn drag_out_child(cx: &mut TestAppContext) {
        use gpui::{MouseButton, point};
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1000.0), px(600.0)));
        let main = ws.read_with(cx, |ws, _| ws.main);
        let (a, va) = quiet_tab(&ws, cx);
        let (_, vb) = quiet_tab(&ws, cx);
        let ka = ws.read_with(cx, |ws, _| ws.tabs[a].key());
        let none = gpui::Modifiers::none();
        // Picks the tab of `v` up in window `w` and moves the pointer to `to`.
        let lift = |v: &Entity<TerminalView>,
                    w: &mut VisualTestContext,
                    to: gpui::Point<Pixels>| {
            let i = ws.read_with(w, |ws, _| {
                (0..ws.tabs.len())
                    .find(|&i| {
                        matches!(&ws.tabs[i], Tab::Terminal(t) if t.panes.iter().any(|p| p.view == *v))
                    })
                    .expect("tab")
            });
            let pill: &'static str = Box::leak(format!("tab-pill-{i}").into_boxed_str());
            let b = w.debug_bounds(pill).expect("drawn");
            let at = point(b.left() + px(20.0), b.center().y);
            w.simulate_mouse_move(at, None, none);
            w.simulate_mouse_down(at, MouseButton::Left, none);
            for p in [
                at + point(px(8.0), px(0.0)),
                at + point(px(12.0), px(0.0)),
                to,
            ] {
                w.simulate_mouse_move(p, MouseButton::Left, none);
                w.run_until_parked();
            }
            assert!(w.update(|_, cx| cx.has_active_drag()), "lifted");
        };
        let strips = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.strips.len());

        // A slip over the edge, and Escape far outside.
        let slip = point(px(300.0), px(-10.0));
        lift(&va, cx, slip);
        assert!(cx.debug_bounds("tab-new-window").is_some(), "the target");
        cx.simulate_mouse_up(slip, MouseButton::Left, none);
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-new-window").is_none(), "gone");
        let out = point(px(1300.0), px(200.0));
        lift(&va, cx, out);
        assert!(ws.read_with(cx, |ws, _| ws.tab_drag.as_ref().is_some_and(|d| d.away)));
        cx.simulate_keystrokes("escape");
        cx.simulate_mouse_up(out, MouseButton::Left, none);
        cx.run_until_parked();
        assert_eq!(strips(cx), 1);

        // For real.
        let origin = cx.update(|w, _| w.bounds().origin);
        lift(&va, cx, out);
        cx.simulate_mouse_up(out, MouseButton::Left, none);
        cx.run_until_parked();
        assert_eq!((strips(cx), place(&ws, &va, cx).1), (2, 1));
        let own = handle_of(&ws, 1, cx);
        let mut w = VisualTestContext::from_window(own, cx);
        let b = w.update(|w, _| w.bounds());
        let at = origin + out;
        assert!(b.contains(&at) || b.right() <= at.x, "{b:?} is at {at:?}");
        assert_ne!(
            b.origin,
            origin + point(px(32.0), px(32.0)),
            "not the usual place"
        );

        // The only tab of its window: no target there; let go over nothing, it stays.
        let far = point(px(300.0), px(3000.0));
        lift(&va, &mut w, far);
        assert!(w.debug_bounds("tab-new-window").is_none());
        w.simulate_mouse_up(far, MouseButton::Left, none);
        w.run_until_parked();
        assert_eq!(strips(cx), 2);

        // Over a part of the main window that its own window doesn't cover: back.
        let on_main = origin + point(px(5.0), px(300.0));
        let to = on_main - w.update(|w, _| w.bounds().origin);
        assert!(super::super::tab_drag_out::far_outside(
            to,
            w.update(|w, _| w.viewport_size())
        ));
        lift(&va, &mut w, to);
        w.simulate_mouse_up(to, MouseButton::Left, none);
        cx.run_until_parked();
        assert_eq!((strips(cx), place(&ws, &va, cx).1), (1, MAIN_STRIP));
        assert_eq!(windows(cx), 1, "the empty window closed");
        assert!(focused_in(&va, main, cx));
        let i = place(&ws, &va, cx).0;
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.tabs[i].key()),
            ka,
            "the same tab"
        );

        // The target in the strip.
        lift(&vb, cx, point(px(600.0), px(300.0)));
        let on = cx.debug_bounds("tab-new-window").expect("target").center();
        cx.simulate_mouse_move(on, MouseButton::Left, none);
        cx.simulate_mouse_up(on, MouseButton::Left, none);
        cx.run_until_parked();
        assert_eq!((strips(cx), place(&ws, &vb, cx).1), (2, 1));
        assert_focus_in_place(&ws, cx);
    }

    #[test]
    fn a_tab_moves_to_a_window_and_back_with_its_session() {
        in_profile("workspace::tab_window::ui_tests::session_moves_child");
    }

    /// Issue #342 step 2b: "Move tab to new window" and "Move tab to main window" move the same terminal view, and
    /// its session reads on: what the remote end sent before, while and after the tab was in its own window is what
    /// the terminal shows, byte for byte, and the stream was opened once (nothing reconnected). Focus follows the
    /// tab into the new window; the window it left keeps none of it (Fable M4).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_tab_moves_to_a_window_and_back_with_its_session"]
    fn session_moves_child(cx: &mut TestAppContext) {
        // The session's reader thread delivers the output: not deterministic for the scheduler, so allowed here.
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let s = scripted_tab(&ws, cx);
        let main = ws.read_with(cx, |ws, _| ws.main);
        s.tx.send(b"one\r\n".to_vec()).expect("send");
        wait_for(&s.view, "one", cx);
        // TERM-146: a pane's switch goes with it.
        s.view.update(cx, |v, _| v.set_long_lines_for_test());

        in_main_window(&ws, cx, |ws, window, cx| {
            ws.move_tab_to_new_window(s.ti, window, cx)
        });
        cx.run_until_parked();
        let (i, strip) = place(&ws, &s.view, cx);
        assert_eq!(strip, 1, "the tab is in the new window's strip");
        assert_eq!(windows(cx), 2);
        let b = handle_of(&ws, 1, cx);
        assert!(
            focused_in(&s.view, b, cx),
            "the moved pane has the new window's keyboard"
        );
        assert!(
            !focused_in(&s.view, main, cx),
            "the main window keeps none of the moved tab's focus"
        );
        assert!(s.view.read_with(cx, |v, _| v.window_bound_for_test()));
        assert!(ws.read_with(cx, |ws, _| ws.is_shown(i)));
        assert!(s.view.read_with(cx, |v, _| v.long_lines_shown_for_test()));
        s.tx.send(b"two\r\n".to_vec()).expect("send");
        wait_for(&s.view, "two", cx);

        // Back, from the detached window (as its tab menu or palette would).
        cx.cx.update(|app| {
            b.update(app, |_, window, app| {
                ws.update(app, |ws, cx| ws.move_tab_to_main(i, window, cx))
            })
            .expect("window")
        });
        cx.run_until_parked();
        let (i, strip) = place(&ws, &s.view, cx);
        assert_eq!(strip, MAIN_STRIP);
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.strips.len()),
            1,
            "the empty window's strip is gone"
        );
        assert_eq!(windows(cx), 1, "the empty window closed");
        assert!(ws.read_with(cx, |ws, _| ws.is_shown(i)));
        assert!(
            focused_in(&s.view, main, cx),
            "the tab has the main window's keyboard again"
        );
        s.tx.send(b"three\r\n".to_vec()).expect("send");
        let text = wait_for(&s.view, "three", cx);

        assert_eq!(
            text, "one\ntwo\nthree",
            "every byte reached the moved tab, in order"
        );
        assert_eq!(s.opened.load(Ordering::SeqCst), 1, "nothing reconnected");
        assert!(!s.view.read_with(cx, |v, _| v.exited()));
    }

    #[test]
    fn a_window_that_cannot_open_loses_no_tab() {
        in_profile("workspace::tab_window::ui_tests::window_fails_child");
    }

    /// Fable M2: when the new window can't be opened, the tab goes back to its place in the window it came from,
    /// with its session, and the banner says so.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_window_that_cannot_open_loses_no_tab"]
    fn window_fails_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, va) = quiet_tab(&ws, cx);
        let (_, vb) = quiet_tab(&ws, cx);
        FAIL_NEXT_WINDOW.with(|f| f.set(true));
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.move_tab_to_new_window(a, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(place(&ws, &va, cx), (a, MAIN_STRIP), "back at its place");
        assert_eq!(place(&ws, &vb, cx).1, MAIN_STRIP);
        assert_eq!(ws.read_with(cx, |ws, _| ws.strips.len()), 1);
        assert_eq!(windows(cx), 1);
        assert!(ws.read_with(cx, |ws, _| ws.banner.is_some()));
        assert!(
            va.read_with(cx, |v, _| v.window_bound_for_test()),
            "bound to the main window again"
        );
        assert!(ws.read_with(cx, |ws, _| ws.is_shown(a)));
    }

    #[test]
    fn closing_a_detached_window_asks_like_a_quit() {
        in_profile("workspace::tab_window::ui_tests::window_close_child");
    }

    /// Issue #342 §9: a detached window with a live session asks before closing, in that window, with Cancel first,
    /// "Move tabs to main window" and Close. The quit guard counts its tabs too, and one window's open sheet is
    /// never replaced from another window (Fable M6).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by closing_a_detached_window_asks_like_a_quit"]
    fn window_close_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, va) = quiet_tab(&ws, cx);
        let (other, _) = quiet_tab(&ws, cx);
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.move_tab_to_new_window(a, window, cx)
        });
        cx.run_until_parked();
        let b = handle_of(&ws, 1, cx);
        let win = ws.read_with(cx, |ws, _| ws.strips[1].win);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);

        // Quit from the main window: the sheet counts the detached window's tab.
        let asked = in_main_window(&ws, cx, |ws, window, cx| !ws.request_quit(window, cx));
        assert!(asked, "a live session in a detached window makes Quit ask");
        let listed = ws.read_with(cx, |ws, _| ws.pending_tabs().unwrap_or_default());
        let (bi, _) = place(&ws, &va, cx);
        assert!(
            listed.contains(&bi),
            "the quit sheet lists the detached window's tab"
        );
        // M6: the detached window's close button while the quit sheet waits in main: it stays open.
        assert!(!bcx.simulate_close(), "another window holds the sheet");
        assert!(ws.read_with(cx, |ws, _| ws.pending_quit && ws.sheet_win == WinId::MAIN));
        ws.update(cx, |ws, _| ws.drop_pending_close());

        // Its own close button: the sheet, in that window, Cancel selected.
        assert!(!bcx.simulate_close(), "a live session: it asks");
        bcx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.pending_window == Some(win)
            && ws.sheet_win == win
            && !ws.close_on_move
            && !ws.close_on_confirm));
        assert!(
            bcx.debug_bounds("close-move").is_some(),
            "three buttons in the detached window"
        );
        cx.run_until_parked();
        assert!(bcx.debug_bounds("close-sheet").is_some());
        assert!(
            cx.debug_bounds("close-sheet").is_none(),
            "the main window draws no sheet"
        );
        // M6: closing a tab in the main window meanwhile doesn't replace that sheet.
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.request_close(vec![other], window, cx)
        });
        assert!(ws.read_with(cx, |ws, _| ws.pending_window == Some(win)
            && ws.sheet_win == win));

        // Move tabs to main window: nothing closes, the window does.
        bcx.simulate_keystrokes("tab");
        assert!(ws.read_with(cx, |ws, _| ws.close_on_move && !ws.close_on_confirm));
        bcx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(place(&ws, &va, cx).1, MAIN_STRIP);
        assert!(!va.read_with(cx, |v, _| v.exited()));
        assert_eq!(ws.read_with(cx, |ws, _| ws.strips.len()), 1);
        assert!(ws.read_with(cx, |ws, _| ws.pending_close.is_none()));

        // Again, and Close: the tab and its window go.
        let (a, _) = place(&ws, &va, cx);
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.move_tab_to_new_window(a, window, cx)
        });
        cx.run_until_parked();
        let b = handle_of(&ws, 1, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        assert!(!bcx.simulate_close());
        bcx.run_until_parked();
        ws.update(cx, |ws, _| {
            ws.close_sheet_step(false);
            ws.close_sheet_step(false);
        });
        assert!(ws.read_with(cx, |ws, _| ws.close_on_confirm && !ws.close_on_move));
        bcx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let open = ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .any(|t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| p.view == va)))
        });
        assert!(!open, "the tab closed");
        assert_eq!(ws.read_with(cx, |ws, _| ws.strips.len()), 1);
    }

    #[test]
    fn a_detached_window_acts_on_its_own_tab() {
        in_profile("workspace::tab_window::ui_tests::actions_route_child");
    }

    /// Issue #342: an action given in a detached window acts on that window's tab; a pane's events are handled in
    /// the window that shows it (its close request opens the sheet there); a background event moves no focus in
    /// either window (UI_SPEC §6).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_detached_window_acts_on_its_own_tab"]
    fn actions_route_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        // A split tab of two parked local panes, and another tab that stays in the main window.
        let (a, va, va2) = {
            let r = in_main_window(&ws, cx, |ws, window, cx| {
                let p1 = local_pane(ws, false, window, cx);
                let p2 = local_pane(ws, false, window, cx);
                let (v1, v2) = (p1.view.clone(), p2.view.clone());
                let uid = next_tab_uid(cx);
                let ti = ws.push_tab(
                    MAIN_STRIP,
                    Tab::Terminal(TermTab::new(uid, vec![p1, p2], 0, Layout::Columns)),
                );
                ws.activate(ti, window, cx);
                (ti, v1, v2)
            });
            cx.run_until_parked();
            r
        };
        let (_, vm) = quiet_tab(&ws, cx);
        let main = ws.read_with(cx, |ws, _| ws.main);
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.move_tab_to_new_window(a, window, cx)
        });
        cx.run_until_parked();
        let b = handle_of(&ws, 1, cx);
        assert!(
            focused_in(&vm, main, cx),
            "the main window shows its other tab, with the keyboard"
        );
        assert!(
            focused_in(&va, b, cx),
            "the moved tab's focused pane has the new window's keyboard"
        );
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);

        // Background events in the detached window's pane move no focus anywhere.
        va.update(cx, |_, cx| cx.emit(TerminalEvent::TitleChanged));
        va.update(cx, |_, cx| cx.emit(TerminalEvent::Attention));
        cx.run_until_parked();
        assert!(focused_in(&vm, main, cx));
        assert!(focused_in(&va, b, cx));

        // A pane's close request is handled in the window that shows it: the other pane gets that window's
        // keyboard, and the main window's stays where it was.
        va.update(cx, |_, cx| cx.emit(TerminalEvent::CloseRequested));
        cx.run_until_parked();
        assert_eq!(place(&ws, &va2, cx).1, 1);
        assert!(
            focused_in(&va2, b, cx),
            "focus moved within the detached window"
        );
        assert!(
            focused_in(&vm, main, cx),
            "the main window's keyboard stays where it was"
        );

        // Rename, given in the detached window: its tab, not the main window's active one.
        bcx.dispatch_action(RenameTab);
        cx.run_until_parked();
        let (ai, _) = place(&ws, &va2, cx);
        let key = ws.read_with(cx, |ws, _| ws.tabs[ai].key());
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.renaming.as_ref().map(|r| r.key)),
            Some(key)
        );
        cx.cx.update(|app| {
            b.update(app, |_, window, app| {
                ws.update(app, |ws, cx| ws.end_tab_rename(false, true, window, cx))
            })
            .expect("window")
        });
        cx.run_until_parked();

        // "Move tab to main window" given in the detached window brings its tab back.
        bcx.dispatch_action(MoveTabToMainWindow);
        cx.run_until_parked();
        assert_eq!(place(&ws, &va2, cx).1, MAIN_STRIP);
        assert_eq!(windows(cx), 1);
        assert!(focused_in(&va2, main, cx));
    }

    // ---------------------------------------------------------------- Fable code review M-1 … M-7

    use super::super::quit_tests::{QUITS, SHUTDOWNS};
    use myxterm_sessions::workspaces::{PaneKind, SavedPane, SavedTab};

    fn quits() -> usize {
        QUITS.load(Ordering::SeqCst)
    }

    /// `f` in window `w` (not the window that drew the workspace last).
    fn in_win<R>(
        ws: &Entity<Workspace>,
        w: AnyWindowHandle,
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        cx.cx.update(|app| {
            w.update(app, |_, window, app| {
                ws.update(app, |ws, cx| f(ws, window, cx))
            })
            .expect("window")
        })
    }

    /// A tab of one parked pane (of saved session `session`, if any) at the end of strip `s`, made and activated in
    /// that strip's window.
    fn parked_tab_in(
        ws: &Entity<Workspace>,
        s: usize,
        session: Option<String>,
        cx: &mut VisualTestContext,
    ) -> (usize, Entity<TerminalView>) {
        let w = handle_of(ws, s, cx);
        let r = in_win(ws, w, cx, |ws, window, cx| {
            let spec = StreamSpec {
                connecting: None,
                connect: Box::new(|| {
                    loop {
                        std::thread::park();
                    }
                }),
            };
            // Where its session leads: an edit there counts both ways.
            let identity = match session.as_deref().and_then(|id| ws.entry_by_id(id)) {
                Some(e) => Identity::Telnet {
                    host: e.host.clone(),
                    port: e.port.expect("a port"),
                    via: None,
                },
                None => Identity::Local {
                    shell: "cmd".into(),
                },
            };
            let view = TerminalView::open_stream(spec, identity, cx).expect("view");
            let pane = ws.wire_pane(view.clone(), session, window, cx);
            let uid = next_tab_uid(cx);
            let ti = ws.push_tab(
                s,
                Tab::Terminal(TermTab::new(uid, vec![pane], 0, Layout::Columns)),
            );
            ws.activate(ti, window, cx);
            (ti, view)
        });
        cx.run_until_parked();
        r
    }

    /// Main-window tab `i` goes into a new window: that window and its id.
    fn detach(
        ws: &Entity<Workspace>,
        i: usize,
        cx: &mut VisualTestContext,
    ) -> (AnyWindowHandle, WinId) {
        in_main_window(ws, cx, |ws, window, cx| {
            ws.move_tab_to_new_window(i, window, cx)
        });
        cx.run_until_parked();
        let s = ws.read_with(cx, |ws, _| ws.strips.len() - 1);
        let win = ws.read_with(cx, |ws, _| ws.strips[s].win);
        (handle_of(ws, s, cx), win)
    }

    /// Fable M-1's invariant, in every window: its keyboard is on something its last frame drew, and on no tab that
    /// another window shows.
    fn assert_focus_in_place(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.run_until_parked();
        let wins: Vec<(usize, AnyWindowHandle, FocusHandle)> = ws.read_with(cx, |ws, _| {
            (0..ws.strips.len())
                .filter_map(|s| {
                    let h = ws.strips[s].handle?;
                    let root = if s == MAIN_STRIP {
                        ws.focus.clone()
                    } else {
                        ws.strips[s].focus.clone()?
                    };
                    Some((s, h, root))
                })
                .collect()
        });
        for (s, h, root) in wins {
            let (drawn, foreign) = in_win(ws, h, cx, |ws, window, cx| {
                let drawn = window.focused(cx).is_none_or(|f| root.contains(&f, window));
                let mine = ws.strip_range(s);
                let foreign = (0..ws.tabs.len())
                    .filter(|i| !mine.contains(i))
                    .any(|i| ws.focus_in_tab(i, window, cx));
                (drawn, foreign)
            });
            assert!(drawn, "window {s}: its keyboard is on something it draws");
            assert!(
                !foreign,
                "window {s}: its keyboard is on no tab another window shows"
            );
        }
    }

    /// Pane `v` holds an edited copy changed on this computer and not uploaded (what the open-edits guard asks about).
    fn attach_dirty(ws: &Entity<Workspace>, v: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        attach_dirty_on(ws, v, None, cx)
    }

    fn attach_dirty_on(
        ws: &Entity<Workspace>,
        v: &Entity<TerminalView>,
        env: Option<&str>,
        cx: &mut VisualTestContext,
    ) {
        let root = std::path::PathBuf::from(
            std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile"),
        )
        .join("edits");
        ws.update(cx, |ws, cx| {
            let fc = cx.new(|_| {
                crate::file_conn::FileConn::for_test(
                    "ops@files.example",
                    env.map(str::to_string),
                    crate::file_conn::Conn::Ready,
                    root,
                )
            });
            fc.update(cx, |c, _| {
                let origin = crate::edit_copy::Origin {
                    host: c.label.clone(),
                    server_name: None,
                };
                let t = c
                    .edits
                    .start("/srv/app/app.conf", "app.conf", origin)
                    .expect("copy dir");
                std::fs::write(t.file(), b"a=1\n").expect("write copy");
                let sha = crate::edit_copy::sha256_file(t.file()).expect("hash");
                t.downloaded(myxterm_files::EditBaseline {
                    path: "/srv/app/app.conf".into(),
                    size: 4,
                    mtime: Some(1_700_000_000),
                    sha256: sha,
                    uid: Some(1000),
                    gid: Some(1000),
                    permissions: Some(0o100644),
                });
                std::fs::write(t.file(), b"a=2 changed here\n").expect("save");
            });
            for t in ws.tabs.iter_mut() {
                if let Tab::Terminal(tt) = t {
                    for p in &mut tt.panes {
                        if &p.view == v {
                            p.conn = Some(fc.clone());
                        }
                    }
                }
            }
        });
    }

    /// The tabs of the last-session file.
    fn last_session_tabs() -> usize {
        let path = myxterm_sessions::data_dir()
            .expect("data dir")
            .join("last-session.toml");
        myxterm_sessions::workspaces::load_last(&path)
            .expect("readable")
            .map_or(0, |w| w.tabs.len())
    }

    /// A saved Telnet session to this computer (nothing listens on port 1).
    fn telnet_entry(
        ws: &Entity<Workspace>,
        env: Option<&str>,
        cx: &mut VisualTestContext,
    ) -> String {
        ws.update(cx, |ws, cx| {
            let id = ws
                .store
                .as_mut()
                .expect("store")
                .add(Entry {
                    name: "core-sw".into(),
                    host: "127.0.0.1".into(),
                    port: Some(1),
                    kind: Kind::Telnet,
                    environment: env.map(str::to_owned),
                    ..Entry::default()
                })
                .expect("add");
            cx.notify();
            id
        })
    }

    #[test]
    fn command_history_asked_in_a_detached_window_takes_its_keys_there() {
        in_profile("workspace::tab_window::ui_tests::history_in_window_child");
    }

    /// Fable M-1: Command history asked in a detached window is drawn and focused there. What the user types reaches
    /// its filter and no terminal in either window (each session's input is captured). Esc gives the keyboard back
    /// to that window's tab; no window's keyboard is ever on something it doesn't draw.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by command_history_asked_in_a_detached_window_takes_its_keys_there"]
    fn history_in_window_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let m = scripted_tab(&ws, cx);
        let d = scripted_tab(&ws, cx);
        let main = ws.read_with(cx, |ws, _| ws.main);
        let (b, win) = detach(&ws, d.ti, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        bcx.dispatch_action(CommandHistory);
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.history_sheet.is_some()
            && ws.history_win == win));
        assert!(ws.read_with(cx, |ws, _| ws.history_sheet_in(WinId::MAIN).is_none()));
        bcx.simulate_input("uptime");
        cx.run_until_parked();
        let filter = ws.read_with(cx, |ws, cx| {
            ws.history_sheet
                .as_ref()
                .map(|(h, _)| h.read(cx).filter_for_test(cx))
        });
        assert_eq!(
            filter.as_deref(),
            Some("uptime"),
            "the typing reached the sheet"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        assert!(
            m.written.lock().expect("m").is_empty(),
            "the main window's session got nothing"
        );
        assert!(
            d.written.lock().expect("d").is_empty(),
            "the detached window's session got nothing"
        );
        assert_focus_in_place(&ws, cx);

        bcx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.history_sheet.is_none()));
        assert!(
            focused_in(&d.view, b, cx),
            "back on the detached window's tab"
        );
        assert!(
            focused_in(&m.view, main, cx),
            "the main window's keyboard never moved"
        );
        assert_focus_in_place(&ws, cx);
    }

    #[test]
    fn a_held_enter_never_discards_the_edited_copies() {
        in_profile("workspace::tab_window::ui_tests::held_discard_child");
    }

    /// BUG-241, in the real windows (main and detached): on PROD one held Enter arms "Discard" and stops there.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_held_enter_never_discards_the_edited_copies"]
    fn held_discard_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        cx.update(|_, cx| crate::bindings(cx));
        let _keep = scripted_tab(&ws, cx);
        let (d, vd) = quiet_tab(&ws, cx);
        attach_dirty_on(&ws, &vd, Some("prod"), cx);
        let (b, _) = detach(&ws, d, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        for marked in [true, false] {
            assert!(!bcx.simulate_close(), "a changed copy: the guard asks");
            cx.run_until_parked();
            bcx.simulate_keystrokes("shift-tab");
            crate::held_key::hold("enter", marked, &mut bcx);
            assert!(
                bcx.debug_bounds("edits-guard").is_some(),
                "still asked ({marked})"
            );
            let dirty = ws.read_with(cx, |ws, cx| {
                (ws.all_file_conns(cx).iter())
                    .map(|c| c.read(cx).edits.items.iter().filter(|t| t.dirty()).count())
                    .sum::<usize>()
            });
            assert_eq!(dirty, 1, "nothing was discarded ({marked})");
            bcx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
        // A new press after the armed one does it.
        assert!(!bcx.simulate_close());
        cx.run_until_parked();
        bcx.simulate_keystrokes("shift-tab");
        crate::held_key::hold("enter", true, &mut bcx);
        crate::held_key::hold("enter", true, &mut bcx);
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.edits_guard.is_none()));
    }

    /// Files as root, on, in the pane of `v`, with a changed copy; its normal connection has one too.
    #[allow(clippy::type_complexity)]
    fn root_in_tab(
        ws: &Entity<Workspace>,
        v: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> (
        Entity<FilesPanel>,
        Entity<crate::file_conn::FileConn>,
        std::path::PathBuf,
    ) {
        attach_dirty(ws, v, cx);
        in_main_window(ws, cx, |ws, window, cx| {
            let p = (ws.tabs.iter_mut())
                .filter_map(|t| match t {
                    Tab::Terminal(t) => Some(&mut t.panes),
                    _ => None,
                })
                .flatten()
                .find(|p| p.view == *v)
                .expect("pane");
            let normal = p.conn.clone().expect("connection");
            let target = SshTarget {
                host: "files.example".into(),
                ..Default::default()
            };
            let panel = cx.new(|cx| FilesPanel::new(normal.clone(), &target, cx));
            p.files = Some(panel.clone());
            ws.wire_files(v, &panel, cx);
            let root = cx.new(|cx| {
                let mut c = crate::file_conn::FileConn::as_root(&normal, cx);
                c.conn = crate::file_conn::Conn::Ready;
                c
            });
            panel.update(cx, |p, cx| p.show_root_for_test(root.clone(), window, cx));
            let file = root.update(cx, |c, _| {
                let origin = crate::edit_copy::Origin {
                    host: c.label.clone(),
                    server_name: None,
                };
                let t = (c.edits.start("/etc/shadow", "shadow", origin)).expect("copy dir");
                std::fs::write(t.file(), b"a=1\n").expect("write copy");
                let sha = crate::edit_copy::sha256_file(t.file()).expect("hash");
                t.downloaded(myxterm_files::EditBaseline {
                    path: "/etc/shadow".into(),
                    size: 4,
                    mtime: Some(1_700_000_000),
                    sha256: sha,
                    uid: Some(0),
                    gid: Some(0),
                    permissions: Some(0o100600),
                });
                std::fs::write(t.file(), b"a=2 changed here\n").expect("save");
                t.file().to_path_buf()
            });
            cx.notify();
            (panel, normal, file)
        })
    }

    #[test]
    fn a_tab_with_files_as_root_says_so_and_never_keeps_a_copy() {
        in_profile("workspace::tab_window::ui_tests::files_as_root_child");
    }

    /// SFTP-101: the tab carries the ROOT plate while Files as root is on; hiding the Files panel ends it. Closing the
    /// tab with a changed copy of a file opened as root offers Cancel and Discard, and nothing that keeps the copy.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_tab_with_files_as_root_says_so_and_never_keeps_a_copy"]
    fn files_as_root_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let _keep = scripted_tab(&ws, cx);
        let (ti, v) = quiet_tab(&ws, cx);
        let plate: &'static str = Box::leak(format!("tab-root-{ti}").into_boxed_str());
        let redraw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        };
        let (panel, normal, file) = root_in_tab(&ws, &v, cx);
        redraw(cx);
        assert!(cx.debug_bounds(plate).is_some(), "the tab says so");

        // While sudo is being asked, the pane takes no typing, from the change on.
        let asked = myxterm_files::root::SudoAsked::default();
        let asking = asked.start();
        let root = panel.read_with(cx, |p, cx| p.root_conn(cx)).expect("shown");
        root.update(cx, |c, cx| c.set_sudo_asked(asked, cx));
        assert!(!v.read_with(cx, |v, cx| v.can_take_input(cx)));
        drop(asking);
        root.update(cx, |_, cx| cx.emit(crate::file_conn::ConnEvent::State));
        std::thread::sleep(myxterm_files::root::TYPING_PAUSE);
        assert!(v.read_with(cx, |v, cx| v.can_take_input(cx)));
        drop(root);

        // The bar of an ended session closes the pane as well: it asks, with "keep" for the ordinary copy.
        let guard = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.edits_guard.as_ref().map(|g| g.at_for_test()))
        };
        v.update(cx, |_, cx| cx.emit(TerminalEvent::CloseRequested));
        redraw(cx);
        assert_eq!(guard(&ws, cx), Some((0, 1)));
        for at in [1, 2, 0] {
            cx.simulate_keystrokes("right");
            assert_eq!(guard(&ws, cx), Some((at, 1)));
        }
        cx.simulate_keystrokes("escape");
        redraw(cx);
        assert!(file.exists());
        normal.update(cx, |c, _| c.edits.discard_dirty());

        // With copies of files opened as root only, the arrows and Tab reach Cancel and Discard.
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.request_close(vec![ti], window, cx)
        });
        redraw(cx);
        assert!(cx.debug_bounds("edits-guard").is_some());
        for (key, at) in [
            ("right", 2),
            ("right", 0),
            ("tab", 2),
            ("left", 0),
            ("shift-tab", 2),
        ] {
            cx.simulate_keystrokes(key);
            assert_eq!(guard(&ws, cx), Some((at, 1)), "{key}");
        }
        cx.simulate_keystrokes("escape");
        redraw(cx);
        assert!(file.exists());

        // Hidden, it can't show its mark: it ends, and the changed copy waits.
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.activate(ti, window, cx);
            let s = ws.strip_in(window);
            if !ws.dock_visible(s, cx) {
                ws.toggle_files(s, cx);
            }
            assert!(panel.read(cx).root_is_on(cx));
            ws.toggle_files(s, cx);
            assert!(!panel.read(cx).root_is_on(cx));
        });
        redraw(cx);
        assert!(cx.debug_bounds(plate).is_none());
        assert!(file.exists());

        // Closed with Discard: nothing of the file is left. The session has ended, so nothing else asks.
        v.update(cx, |v, cx| v.exit_for_test(cx));
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.request_close(vec![ti], window, cx)
        });
        redraw(cx);
        assert!(cx.debug_bounds("edits-guard").is_some(), "it still asks");
        #[cfg(unix)]
        let locked = {
            use std::os::unix::fs::PermissionsExt;
            // The copy can't be deleted: as on Windows, where the editor still has it open.
            let dir = file.parent().expect("folder").to_path_buf();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("chmod");
            dir
        };
        cx.simulate_keystrokes("right enter");
        redraw(cx);
        assert!(ws.read_with(cx, |ws, _| ws.edits_guard.is_none() && ws.tabs.len() == ti));
        drop(panel);
        redraw(cx);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let said = ws
                .read_with(cx, |ws, _| ws.banner.clone())
                .unwrap_or_default();
            let left = file.exists();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700))
                .expect("chmod");
            assert!(left && said.contains("shadow"), "{said:?}");
        }
        #[cfg(not(unix))]
        assert!(!file.exists());
    }

    #[test]
    fn files_as_root_is_never_on_out_of_sight() {
        in_profile("workspace::tab_window::ui_tests::root_in_sight_child");
    }

    /// SFTP-101 (R2 N3, S5): while Files as root is on in the pane in front, its panel is drawn whatever the settings
    /// say; hiding Files in another tab or in the other pane of the tab ends it. "Keep" keeps the ordinary copy only.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by files_as_root_is_never_on_out_of_sight"]
    fn root_in_sight_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let _keep = scripted_tab(&ws, cx);
        let (other, _) = quiet_tab(&ws, cx);
        let (ti, v) = quiet_tab(&ws, cx);
        let (panel, normal, file) = root_in_tab(&ws, &v, cx);
        let again = |cx: &mut VisualTestContext| {
            let root = panel.read_with(cx, |p, cx| p.root_conn(cx)).expect("shown");
            root.update(cx, |c, _| c.conn = crate::file_conn::Conn::Ready);
            assert!(panel.read_with(cx, |p, cx| p.root_is_on(cx)));
        };
        for auto in [false, true] {
            in_main_window(&ws, cx, |ws, window, cx| {
                again_settings(ws, auto);
                ws.activate(ti, window, cx);
                assert!(ws.dock_visible(ws.strip_in(window), cx), "auto {auto}");
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("files-root-mark").is_some(), "auto {auto}");
            // Hidden in the other tab, where the panel was open.
            in_main_window(&ws, cx, |ws, window, cx| {
                ws.activate(other, window, cx);
                let s = ws.strip_in(window);
                if !ws.dock_visible(s, cx) {
                    ws.toggle_files(s, cx);
                }
                assert!(panel.read(cx).root_is_on(cx), "opening ends nothing");
                ws.toggle_files(s, cx);
                assert!(!panel.read(cx).root_is_on(cx), "auto {auto}");
            });
            cx.run_until_parked();
            again(cx);
        }

        // Two panes: the panel follows the pane in front.
        in_main_window(&ws, cx, |ws, window, cx| {
            let beside = local_pane(ws, false, window, cx);
            let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) else {
                panic!("the tab")
            };
            t.panes.push(beside);
            t.focused = 1;
            again_settings(ws, false);
            ws.files_open = true;
            ws.activate(ti, window, cx);
            let s = ws.strip_in(window);
            assert!(ws.dock_visible(s, cx) && panel.read(cx).root_is_on(cx));
            ws.toggle_files(s, cx);
            assert!(!ws.dock_visible(s, cx) && !panel.read(cx).root_is_on(cx));
        });
        // Files closed by setting: the keyboard goes to the other pane and back. The mark and End stay on screen, and
        // Hide from the other pane ends it (check P1).
        for auto in [false, true] {
            again(cx);
            in_main_window(&ws, cx, |ws, window, cx| {
                again_settings(ws, auto);
                let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) else {
                    panic!("the tab")
                };
                t.focused = 0;
                let other = t.panes[1].view.focus_handle(cx);
                ws.activate(ti, window, cx);
                // By key, and by a click into it.
                if auto {
                    ws.focus_pane(1, window, cx);
                } else {
                    window.focus(&other, cx);
                }
            });
            cx.run_until_parked();
            in_main_window(&ws, cx, |ws, window, cx| {
                // The pane was put in by hand, so nobody listens to it.
                let Some(Tab::Terminal(t)) = ws.tabs.get(ti) else {
                    panic!("the tab")
                };
                let view = t.panes[1].view.clone();
                ws.follow_pane_focus(&view, window, cx);
            });
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            ws.read_with(cx, |ws, cx| {
                let Tab::Terminal(t) = &ws.tabs[ti] else {
                    panic!("the tab")
                };
                assert_eq!(t.focused, 1);
                assert!(panel.read(cx).root_is_on(cx));
            });
            assert!(cx.debug_bounds("files-root-mark").is_some(), "auto {auto}");
            in_main_window(&ws, cx, |ws, window, cx| {
                let s = ws.strip_in(window);
                ws.toggle_files(s, cx);
                assert!(!panel.read(cx).root_is_on(cx) && !ws.dock_visible(s, cx));
            });
            cx.run_until_parked();
        }
        in_main_window(&ws, cx, |ws, _, cx| {
            // Alone again.
            drop(ws.remove_pane(ti, 1, cx));
        });
        cx.run_until_parked();

        v.update(cx, |v, cx| v.exit_for_test(cx));
        // "Close and keep the copies": that of the file opened as root goes all the same.
        let kept = normal.read_with(cx, |c, _| c.edits.items[0].file().to_path_buf());
        assert!(kept.exists() && file.exists());
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.request_close(vec![ti], window, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("right enter");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.edits_guard.is_none() && ws.tabs.len() == ti));
        assert!(kept.exists() && !file.exists());
    }

    fn again_settings(ws: &mut Workspace, auto: bool) {
        ws.files_auto = auto;
        ws.files_open = false;
        ws.files_hidden = true;
    }

    #[test]
    fn an_editor_tab_asks_about_its_unsaved_text() {
        in_profile("workspace::tab_window::ui_tests::editor_tab_child");
    }

    /// EDIT-001: a file is open in one tab only; a clean one closes without a word; one with typing in it asks, and only
    /// about itself. Quitting asks about texts first and then about the copies of local editors.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_editor_tab_asks_about_its_unsaved_text"]
    fn editor_tab_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let (ti, v) = quiet_tab(&ws, cx);
        attach_dirty(&ws, &v, cx);
        let fc = ws.read_with(cx, |ws, cx| ws.all_file_conns(cx).remove(0));
        const PATH: &str = "/srv/app/b.conf";
        let edit = |cx: &mut VisualTestContext| {
            let before = fc.read_with(cx, |c, _| c.test_tabs.borrow().len());
            let place = crate::editor_view::Place::Remote(fc.clone());
            let at = in_main_window(&ws, cx, |ws, window, cx| {
                ws.activate(ti, window, cx);
                ws.open_text(place, PATH, false, window, cx);
                ws.active_in(window)
            });
            cx.run_until_parked();
            let asked = fc.read_with(cx, |c, _| c.test_tabs.borrow()[before..].to_vec());
            if let Some((id, _)) = asked.last() {
                let read = crate::editor_view::read_for_test(PATH, b"b=1\n");
                fc.update(cx, |c, cx| c.tab_said(*id, read, cx));
                cx.run_until_parked();
            }
            assert!(ws.read_with(cx, |ws, _| matches!(ws.tabs[at], Tab::Editor(_))));
            at
        };
        let close = |at: usize, cx: &mut VisualTestContext| {
            in_main_window(&ws, cx, |ws, window, cx| {
                ws.request_close(vec![at], window, cx)
            });
            cx.run_until_parked();
        };
        let asked = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                (ws.edits_guard.as_ref()).map(|g| g.lines_for_test().to_vec())
            })
        };
        let tabs = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs.len());
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
        };

        let at = edit(cx);
        assert_eq!(at, ti + 1, "beside its terminal");
        let n = tabs(cx);
        assert_eq!((edit(cx), tabs(cx)), (at, n), "the same tab");
        close(at, cx);
        assert_eq!((asked(cx), tabs(cx)), (None, n - 1), "nothing typed");

        let at = edit(cx);
        cx.simulate_input("x");
        close(at, cx);
        let lines = asked(cx).expect("it asks");
        assert!(lines.len() == 1 && lines[0].contains(PATH), "{lines:?}");
        press("enter", cx);
        assert_eq!((asked(cx), tabs(cx)), (None, n), "Enter is Cancel");
        cx.simulate_input("y");
        cx.run_until_parked();

        let quit = |cx: &mut VisualTestContext| {
            in_main_window(&ws, cx, |ws, window, cx| ws.request_quit(window, cx));
            cx.run_until_parked();
        };
        quit(cx);
        let lines = asked(cx).expect("it asks");
        assert!(lines.len() == 1 && lines[0].contains(PATH), "{lines:?}");
        press("right enter", cx);
        let lines = asked(cx).expect("about the copies too");
        assert!(lines.len() == 1 && !lines[0].contains(PATH), "{lines:?}");
        press("escape", cx);
        assert_eq!((asked(cx), tabs(cx)), (None, n));

        // What was agreed to for that quit doesn't count any more.
        close(at, cx);
        assert!(asked(cx).expect("it asks again")[0].contains(PATH));
        press("right enter", cx);
        assert_eq!((asked(cx), tabs(cx)), (None, n - 1));
        assert_eq!(
            fc.update(cx, |c, _| c.edits.dirty_now()),
            1,
            "the copy stays"
        );
    }

    #[test]
    fn the_open_edits_guard_answers_in_the_window_that_asked() {
        in_profile("workspace::tab_window::ui_tests::guard_in_window_child");
    }

    /// Fable M-1: a detached window's close button with a changed edited copy: the guard is drawn in that window and
    /// answered there by keyboard (Keep, then the close sheet in the same window, then Esc). The main window's
    /// session receives nothing, and every window's keyboard stays on what it draws.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_open_edits_guard_answers_in_the_window_that_asked"]
    fn guard_in_window_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let m = scripted_tab(&ws, cx);
        let (d, vd) = quiet_tab(&ws, cx);
        attach_dirty(&ws, &vd, cx);
        let (b, win) = detach(&ws, d, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        assert!(!bcx.simulate_close(), "a changed copy: the guard asks");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.edits_guard_in(win)));
        assert!(
            bcx.debug_bounds("edits-guard").is_some(),
            "drawn where it was asked"
        );
        assert!(
            cx.debug_bounds("edits-guard").is_none(),
            "not in the main window"
        );
        assert_focus_in_place(&ws, cx);
        // Keep: the close goes on, and the live session's sheet opens in the same window.
        bcx.simulate_keystrokes("right enter");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.edits_guard.is_none()));
        assert!(ws.read_with(cx, |ws, _| ws.pending_close.is_some()
            && ws.sheet_win == win));
        assert!(bcx.debug_bounds("close-sheet").is_some());
        bcx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.pending_close.is_none()));
        assert!(focused_in(&vd, b, cx));
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        assert!(
            m.written.lock().expect("m").is_empty(),
            "the main window's session got nothing"
        );
        assert_focus_in_place(&ws, cx);
    }

    #[test]
    fn quit_asks_whatever_has_the_keyboard() {
        in_profile("workspace::tab_window::ui_tests::quit_undrawn_child");
    }

    /// Fable M-2: Quit in a detached window whose keyboard is on something it doesn't draw (GPUI then sends the
    /// action to the window's root, below the workspace) still asks: the quit sheet is up, the app runs on, the
    /// session is live. Such a focus is put back on the window's tab after its next frame.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by quit_asks_whatever_has_the_keyboard"]
    fn quit_undrawn_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, va) = quiet_tab(&ws, cx);
        let (b, _) = detach(&ws, a, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        let stray = in_win(&ws, b, cx, |_, window, cx| {
            let f = cx.focus_handle();
            window.focus(&f, cx);
            f
        });
        bcx.dispatch_action(Quit);
        cx.run_until_parked();
        assert!(
            ws.read_with(cx, |ws, _| ws.pending_quit),
            "the quit sheet asks"
        );
        assert_eq!(quits(), 0, "the app is running");
        assert!(!va.read_with(cx, |v, _| v.exited()));
        ws.update(cx, |ws, cx| {
            ws.drop_pending_close();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            focused_in(&va, b, cx),
            "the sheet's focus went back to the tab"
        );

        let stray2 = in_win(&ws, b, cx, |_, window, cx| {
            let f = cx.focus_handle();
            window.focus(&f, cx);
            f
        });
        cx.run_until_parked();
        assert!(
            focused_in(&va, b, cx),
            "a focus the window doesn't draw is repaired"
        );
        assert_focus_in_place(&ws, cx);
        drop((stray, stray2));
    }

    #[test]
    fn a_window_keeps_its_keyboard_when_dialogs_come_and_go() {
        in_profile("workspace::tab_window::ui_tests::focus_returns_child");
    }

    /// Fable M-2: a close sheet in a detached window that goes away because its tab went: the window's other tab
    /// has its keyboard. The palette opened in a detached window while open in the main one: the main window's
    /// keyboard goes back to its active tab.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_window_keeps_its_keyboard_when_dialogs_come_and_go"]
    fn focus_returns_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, va) = quiet_tab(&ws, cx);
        let (_, vm) = quiet_tab(&ws, cx);
        let main = ws.read_with(cx, |ws, _| ws.main);
        let (b, win) = detach(&ws, a, cx);
        let s = ws.read_with(cx, |ws, _| ws.strip_ix(win).expect("strip"));
        let (x, _) = parked_tab_in(&ws, s, None, cx);
        let key = ws.read_with(cx, |ws, _| ws.tabs[x].key());
        in_win(&ws, b, cx, |ws, window, cx| {
            ws.request_close(vec![x], window, cx)
        });
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.pending_close.is_some()
            && ws.sheet_win == win));
        // The tab goes without anyone touching the keyboard (as when a queue replaces it).
        ws.update(cx, |ws, cx| {
            let i = ws.tab_index(key).expect("open");
            let gone = ws.remove_tab(i);
            ws.forget_tab(gone.key());
            cx.notify();
        });
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.pending_close.is_none()));
        assert!(
            focused_in(&va, b, cx),
            "the window's other tab has its keyboard"
        );
        assert_focus_in_place(&ws, cx);

        in_main_window(&ws, cx, |ws, window, cx| ws.open_palette(window, cx));
        cx.run_until_parked();
        in_win(&ws, b, cx, |ws, window, cx| ws.open_palette(window, cx));
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| {
            ws.palette.as_ref().is_some_and(|p| p.win == win)
        }));
        assert!(
            focused_in(&vm, main, cx),
            "the main window's keyboard is on its tab again"
        );
        assert_focus_in_place(&ws, cx);
    }

    #[test]
    fn closing_the_main_window_after_the_edits_guard_quits() {
        in_profile("workspace::tab_window::ui_tests::main_close_quits_child");
    }

    /// Fable M-3: the main window's close button, the open-edits guard, Keep, with a detached window open and
    /// nothing else to ask: the app quits (one function for both close paths), the end-of-run work ran once, and
    /// the last session holds the tabs of both windows.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by closing_the_main_window_after_the_edits_guard_quits"]
    fn main_close_quits_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update(cx, |ws, _| {
            // Live sessions close without a question (issue #227's setting), so only the guard asks.
            ws.confirm_close = false;
            ws.restore_last = true;
        });
        let (_, vm) = quiet_tab(&ws, cx);
        attach_dirty(&ws, &vm, cx);
        let (d, _) = quiet_tab(&ws, cx);
        let (b, _) = detach(&ws, d, cx);
        assert!(!cx.simulate_close(), "the changed copy: the guard asks");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.edits_guard_in(WinId::MAIN)));
        cx.simulate_keystrokes("right enter");
        let bcx = VisualTestContext::from_window(b, &cx.cx);
        bcx.run_until_parked();
        assert_eq!(quits(), 1, "the app quits, the detached window with it");
        assert_eq!(
            SHUTDOWNS.load(Ordering::SeqCst),
            1,
            "the end-of-run work ran, once"
        );
        assert!(ws.read_with(&bcx, |ws, _| ws.shut_down));
        assert_eq!(
            last_session_tabs(),
            2,
            "the last session has both windows' tabs"
        );
    }

    #[test]
    fn a_window_that_goes_away_leaves_nothing_behind() {
        in_profile("workspace::tab_window::ui_tests::window_gone_child");
    }

    /// Fable M-4: a live tab in a detached window, a quit sheet asked there, and the window removed without its
    /// close handler: the tab is in the main window with the same view and session, the sheet is gone, and Quit from
    /// the main window asks again. A sheet slot whose holder is gone heals itself.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_window_that_goes_away_leaves_nothing_behind"]
    fn window_gone_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, va) = quiet_tab(&ws, cx);
        let (b, win) = detach(&ws, a, cx);
        let asked = in_win(&ws, b, cx, |ws, window, cx| !ws.request_quit(window, cx));
        assert!(asked);
        assert!(ws.read_with(cx, |ws, _| ws.pending_quit && ws.sheet_win == win));
        cx.cx
            .update(|app| b.update(app, |_, w, _| w.remove_window()).expect("window"));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        let (_, s) = place(&ws, &va, cx);
        assert_eq!(s, MAIN_STRIP, "the tab came to the main window");
        assert!(!va.read_with(cx, |v, _| v.exited()), "with its session");
        assert!(va.read_with(cx, |v, _| v.window_bound_for_test()));
        assert_eq!(ws.read_with(cx, |ws, _| ws.strips.len()), 1);
        assert!(ws.read_with(cx, |ws, _| ws.pending_close.is_none() && !ws.pending_quit));
        let asked = in_main_window(&ws, cx, |ws, window, cx| !ws.request_quit(window, cx));
        assert!(asked, "Quit from the main window asks again");
        assert!(ws.read_with(cx, |ws, _| ws.pending_quit && ws.sheet_win == WinId::MAIN));

        // A holder that no longer exists doesn't hold the slot.
        ws.update(cx, |ws, _| {
            ws.drop_pending_close();
            ws.pending_close = Some(Vec::new());
            ws.sheet_win = WinId(99);
        });
        let asked = in_main_window(&ws, cx, |ws, window, cx| !ws.request_quit(window, cx));
        assert!(asked);
        assert!(ws.read_with(cx, |ws, _| ws.pending_quit && ws.sheet_win == WinId::MAIN));
    }

    #[test]
    fn the_connect_queue_wakes_after_the_window_that_armed_it_closed() {
        in_profile("workspace::tab_window::ui_tests::queue_wake_child");
    }

    /// Fable M-5: the bulk-connect queue has a waiting cold tab; an Attention from a pane in a detached window makes
    /// it look (the four PROD tabs before it don't start, so it arms its one wake); that window closes; when the
    /// clock passes the wake, the queue looks again, in the main window, and takes the last tab.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_connect_queue_wakes_after_the_window_that_armed_it_closed"]
    fn queue_wake_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, va) = quiet_tab(&ws, cx);
        let (b, _) = detach(&ws, a, cx);
        // Five cold PROD tabs (the queue never starts PROD: each frees its place). Queued without a change event.
        let keys = in_main_window(&ws, cx, |ws, _, cx| {
            (0..5)
                .map(|n| {
                    let saved = SavedTab {
                        panes: vec![SavedPane {
                            kind: PaneKind::Ssh,
                            address: Some(format!("ops@192.0.2.{}", n + 1)),
                            environment: Some("PROD".into()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    };
                    let t = ws.new_cold(saved, cx);
                    let i = ws.push_tab(MAIN_STRIP, Tab::Cold(t));
                    ws.tabs[i].key()
                })
                .collect::<Vec<_>>()
        });
        ws.update(cx, |ws, _| {
            ws.wsp.queue.resume();
            ws.wsp.queue.push(keys);
        });
        va.update(cx, |_, cx| cx.emit(TerminalEvent::Attention));
        cx.run_until_parked();
        assert_eq!(ws.read_with(cx, |ws, _| ws.wsp.queue.waiting()), 1);
        assert!(
            ws.read_with(cx, |ws, _| ws.wsp.queue_task.is_some()),
            "the wake is armed"
        );
        cx.cx
            .update(|app| b.update(app, |_, w, _| w.remove_window()).expect("window"));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        std::thread::sleep(crate::cold::RETRY + std::time::Duration::from_millis(100));
        cx.executor().advance_clock(crate::cold::RETRY * 4);
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.wsp.queue.waiting()),
            0,
            "the wake ran after the window that armed it closed"
        );
    }

    #[test]
    fn a_detached_window_can_be_moved_and_closed_on_drawn_decorations() {
        in_profile("workspace::tab_window::ui_tests::csd_child");
    }

    /// Fable M-6: where the compositor gives client-side decorations (GNOME Wayland), a detached window draws a
    /// drag area and the window controls in its tab bar, and its close control asks like its close button.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_detached_window_can_be_moved_and_closed_on_drawn_decorations"]
    fn csd_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, _) = quiet_tab(&ws, cx);
        let (b, win) = detach(&ws, a, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        assert!(
            bcx.debug_bounds("wc-close").is_none(),
            "the system draws them"
        );
        cx.cx.simulate_window_decorations_change(
            b,
            gpui::Decorations::Client {
                tiling: gpui::Tiling::default(),
            },
        );
        bcx.run_until_parked();
        let drag = bcx.debug_bounds("tb-drag").expect("a drag area");
        assert!(f32::from(drag.size.width) >= 40.0, "{drag:?}");
        assert!(
            bcx.debug_bounds("tb-show-bar").is_none(),
            "no command bar button"
        );
        let close = bcx.debug_bounds("wc-close").expect("a drawn close button");
        bcx.simulate_click(close.center(), gpui::Modifiers::none());
        bcx.run_until_parked();
        assert!(
            ws.read_with(cx, |ws, _| ws.pending_window == Some(win)
                && ws.sheet_win == win),
            "a live session: the close sheet asks in that window"
        );
        assert_eq!(windows(cx), 2);
    }

    #[test]
    fn a_detached_window_title_says_prod() {
        in_profile("workspace::tab_window::ui_tests::prod_title_child");
    }

    /// Fable M-7: the detached window's OS title starts with "PROD · " while its active tab is a PROD session, and
    /// follows the active tab and the session's environment.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_detached_window_title_says_prod"]
    fn prod_title_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let id = telnet_entry(&ws, Some("PROD"), cx);
        cx.run_until_parked();
        let (a, va) = parked_tab_in(&ws, MAIN_STRIP, Some(id.clone()), cx);
        let (b, win) = detach(&ws, a, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        cx.run_until_parked();
        let prod = |bcx: &mut VisualTestContext| {
            let t = bcx.window_title().unwrap_or_default();
            assert!(t.ends_with("MyXterm"), "{t}");
            // An elevated app (a Windows CI runner) puts the administrator mark in front.
            t.contains("PROD \u{b7} ")
        };
        assert!(prod(&mut bcx), "a PROD tab");
        let s = ws.read_with(cx, |ws, _| ws.strip_ix(win).expect("strip"));
        parked_tab_in(&ws, s, None, cx);
        cx.run_until_parked();
        assert!(!prod(&mut bcx), "another tab shown");
        let (ai, _) = place(&ws, &va, cx);
        in_win(&ws, b, cx, |ws, window, cx| ws.activate(ai, window, cx));
        cx.run_until_parked();
        assert!(prod(&mut bcx), "the PROD tab again");
        ws.update(cx, |ws, cx| {
            let mut e = ws.entry_by_id(&id).cloned().expect("entry");
            e.environment = None;
            ws.store.as_mut().expect("store").update(e).expect("update");
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!prod(&mut bcx), "the session is no longer PROD");
    }

    #[test]
    fn quit_with_two_windows_asks_once_and_ends_once() {
        in_profile("workspace::tab_window::ui_tests::quit_two_windows_child");
    }

    /// Fable M-7: Quit asked in a detached window: one sheet, in that window (asked again from the main window, no
    /// second one); confirmed there, the app quits once, the end-of-run work runs once, and the last session lists
    /// the tabs of both windows.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by quit_with_two_windows_asks_once_and_ends_once"]
    fn quit_two_windows_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update(cx, |ws, _| ws.restore_last = true);
        quiet_tab(&ws, cx);
        let (a, _) = quiet_tab(&ws, cx);
        let (b, win) = detach(&ws, a, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        bcx.dispatch_action(Quit);
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.pending_quit && ws.sheet_win == win));
        let again = in_main_window(&ws, cx, |ws, window, cx| ws.request_quit(window, cx));
        assert!(!again);
        assert!(ws.read_with(cx, |ws, _| ws.sheet_win == win), "one sheet");
        assert!(bcx.debug_bounds("close-sheet").is_some());
        assert!(cx.debug_bounds("close-sheet").is_none());
        bcx.simulate_keystrokes("tab");
        assert!(ws.read_with(cx, |ws, _| ws.close_on_confirm));
        bcx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(quits(), 1);
        // What GPUI's quit does next: every `on_app_quit` handler.
        cx.cx.update(|app| app.shutdown());
        assert_eq!(SHUTDOWNS.load(Ordering::SeqCst), 1);
        assert_eq!(last_session_tabs(), 2, "both windows' tabs");
    }

    #[test]
    fn the_palette_of_a_detached_window_opens_there() {
        in_profile("workspace::tab_window::ui_tests::palette_opens_here_child");
    }

    /// Fable M-7 (open question 3): a saved session opened from a detached window's palette opens in that window.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_palette_of_a_detached_window_opens_there"]
    fn palette_opens_here_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let id = telnet_entry(&ws, None, cx);
        let (a, _) = quiet_tab(&ws, cx);
        let (b, win) = detach(&ws, a, cx);
        in_win(&ws, b, cx, |ws, window, cx| {
            ws.open_palette(window, cx);
            ws.run_palette_item(PaletteItem::Host(id.clone()), false, false, window, cx);
        });
        cx.run_until_parked();
        let (n, session) = ws.read_with(cx, |ws, _| {
            let s = ws.strip_ix(win).expect("strip");
            let r = ws.strip_range(s);
            let session = match &ws.tabs[ws.active_of(s)] {
                Tab::Terminal(t) => t.pane().session.clone(),
                _ => None,
            };
            (r.len(), session)
        });
        assert_eq!(n, 2, "the new tab is in the detached window");
        assert_eq!(session, Some(id), "and shown there");
    }

    #[test]
    fn a_refused_close_leaves_the_other_sheet_as_it_was() {
        in_profile("workspace::tab_window::ui_tests::refused_keeps_sheet_child");
    }

    /// Fable M-7 (design M6): a close sheet in the main window; the detached window's close is refused meanwhile.
    /// The sheet still lists the same tabs, and confirming it closes those tabs only.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_refused_close_leaves_the_other_sheet_as_it_was"]
    fn refused_keeps_sheet_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, va) = quiet_tab(&ws, cx);
        let (_, vo) = quiet_tab(&ws, cx);
        let (_, vk) = quiet_tab(&ws, cx);
        let (b, _) = detach(&ws, a, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        let (oi, _) = place(&ws, &vo, cx);
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.request_close(vec![oi], window, cx)
        });
        let keys = ws.read_with(cx, |ws, _| ws.pending_close.clone());
        assert!(keys.is_some());
        assert!(!bcx.simulate_close(), "the main window holds the sheet");
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.pending_close.clone()),
            keys,
            "the same tabs"
        );
        assert!(ws.read_with(cx, |ws, _| ws.sheet_win == WinId::MAIN
            && ws.pending_window.is_none()));
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let open = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                ws.tabs.iter().any(
                    |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == v)),
                )
            })
        };
        assert!(!open(&vo, cx), "the sheet's tab closed");
        assert!(open(&va, cx), "the detached window's tab didn't");
        assert!(open(&vk, cx));
        assert_eq!(windows(cx), 2);
    }

    #[test]
    fn two_windows_draw_nothing_when_idle_and_output_draws_one() {
        in_profile("workspace::tab_window::ui_tests::renders_child");
    }

    /// Fable M-7 (the M7 limits for 0.1.5): with two windows and no input, neither window's workspace draws; output
    /// in the detached window's shown pane draws no frame of the main window.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by two_windows_draw_nothing_when_idle_and_output_draws_one"]
    fn renders_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        // The launch update check runs once, at a pid-seeded 10-60 s, and goes to the network; its result (an update
        // toast for this 0.1.0 test build) draws whenever the network answers. Not what this test measures: its start
        // draws nothing (an_automatic_update_check_draws_only_the_updates_page), and no test reaches the network.
        ws.update(cx, |ws, _| ws.upd_timer = None);
        quiet_tab(&ws, cx);
        let s = scripted_tab(&ws, cx);
        let main = ws.read_with(cx, |ws, _| ws.main);
        let (b, _) = detach(&ws, s.ti, cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let count = || {
            (
                hooks::renders(main.window_id()),
                hooks::renders(b.window_id()),
            )
        };
        assert!(count().0 > 0 && count().1 > 0, "both windows drew");
        // A window just opened may still draw a settling frame (seen on Linux CI): idle is measured from the next
        // 10 s step on.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(10));
        cx.run_until_parked();
        let (m0, b0) = count();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(10));
        cx.run_until_parked();
        assert_eq!(count(), (m0, b0), "idle: neither window draws");
        s.tx.send(b"out\r\n".to_vec()).expect("send");
        wait_for(&s.view, "out", cx);
        // The session parses on its own thread: its text can show before its notice reaches the window.
        for _ in 0..300 {
            if count().1 > b0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            cx.run_until_parked();
        }
        let (m1, b1) = count();
        assert!(b1 > b0, "the detached window drew it");
        assert_eq!(
            m1, m0,
            "output in the detached window draws no frame of the main window"
        );
    }

    #[cfg(feature = "agents")]
    #[test]
    fn a_toast_in_two_windows_of_different_sizes_draws_once_per_change() {
        in_profile("workspace::tab_window::ui_tests::toast_sizes_child");
    }

    /// MCP-001 (review M7) with issue #342: both windows draw the toast stack, at their own sizes; only the main
    /// window's is measured for the agent card (the cards live there). Both used to write one cell, so each window
    /// found the other's bounds in it and asked for another frame: an endless redraw while a toast showed.
    #[cfg(feature = "agents")]
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_toast_in_two_windows_of_different_sizes_draws_once_per_change"]
    fn toast_sizes_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update(cx, |ws, _| ws.upd_timer = None);
        quiet_tab(&ws, cx);
        let (t, _) = quiet_tab(&ws, cx);
        let main = ws.read_with(cx, |ws, _| ws.main);
        let (b, _) = detach(&ws, t, cx);
        ws.update(cx, |ws, cx| {
            ws.push_disclosure_toast("Update checks are on.".into(), cx)
        });
        cx.run_until_parked();
        let measured = ws.read_with(cx, |ws, _| ws.agents.toast_bounds.get());
        assert!(measured.is_some(), "the main window's stack is measured");
        let bcx = VisualTestContext::from_window(b, &cx.cx);
        bcx.simulate_resize(gpui::size(px(900.0), px(650.0)));
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.agents.toast_bounds.get()),
            measured,
            "a detached window's stack, at its own size, is not"
        );
        let count = || {
            (
                hooks::renders(main.window_id()),
                hooks::renders(b.window_id()),
            )
        };
        let (m0, b0) = count();
        ws.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            count(),
            (m0 + 1, b0 + 1),
            "one change: one frame per window"
        );
    }

    #[test]
    fn main_window_dialogs_asked_in_a_detached_window_type_in_the_main_window() {
        in_profile("workspace::tab_window::ui_tests::main_dialogs_child");
    }

    /// Fable R-1: Save workspace and New folder, asked in a detached window, are drawn only by the main window. They
    /// are made there, the main window comes forward, and its keyboard is in the name field: the name typed (into
    /// the window in front, as the system sends it) and Enter reach the field, never a session, and what is created
    /// has that name (no default "New folder" committed by a lost focus).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by main_window_dialogs_asked_in_a_detached_window_type_in_the_main_window"]
    fn main_dialogs_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let m = scripted_tab(&ws, cx);
        let d = scripted_tab(&ws, cx);
        let main = ws.read_with(cx, |ws, _| ws.main);
        let (b, _) = detach(&ws, d.ti, cx);
        let mut bcx = VisualTestContext::from_window(b, &cx.cx);
        let front = |cx: &mut VisualTestContext| cx.cx.update(|app| app.active_window());
        let nothing_typed = |cx: &mut VisualTestContext| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            cx.run_until_parked();
            assert!(
                m.written.lock().expect("m").is_empty(),
                "the main window's session got nothing"
            );
            assert!(
                d.written.lock().expect("d").is_empty(),
                "the detached window's session got nothing"
            );
        };

        bcx.dispatch_action(SaveWorkspace);
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.wsp.sheet.is_some()));
        assert_eq!(front(cx), Some(main), "the main window came forward");
        assert_focus_in_place(&ws, cx);
        // The default name is selected: typing replaces it.
        cx.simulate_input("lab-a");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        nothing_typed(cx);
        let names: Vec<String> = ws.update(cx, |ws, _| {
            ws.saved_workspaces()
                .map(|w| w.workspaces().iter().map(|w| w.name.clone()).collect())
                .unwrap_or_default()
        });
        assert_eq!(
            names,
            vec!["lab-a".to_string()],
            "saved under the typed name"
        );
        assert!(
            focused_in(&d.view, b, cx),
            "the detached window's keyboard never moved"
        );

        // New folder from the detached window: the field is the main window's sidebar.
        in_win(&ws, b, cx, |_, window, _| window.activate_window());
        cx.run_until_parked();
        bcx.dispatch_action(NewFolder);
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.edit.is_some()));
        assert_eq!(front(cx), Some(main), "the main window came forward");
        assert_focus_in_place(&ws, cx);
        cx.simulate_input("core");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        nothing_typed(cx);
        let folders = ws.read_with(cx, |ws, _| {
            ws.store.as_ref().map(|s| s.folders()).unwrap_or_default()
        });
        assert_eq!(
            folders,
            vec![vec!["core".to_string()]],
            "only the typed folder, no default one"
        );
        assert!(focused_in(&d.view, b, cx));
        assert!(focused_in(&m.view, main, cx) || ws.read_with(cx, |ws, _| ws.tree.edit.is_none()));
    }

    /// The open question, as its sheet says it.
    fn question(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Option<crate::close_sheet::Sheet> {
        ws.read_with(cx, |ws, cx| {
            let tabs = ws.pending_tabs()?;
            Some(ws.close_sheet_text(&tabs, cx))
        })
    }

    fn is_open(
        ws: &Entity<Workspace>,
        v: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> bool {
        ws.read_with(cx, |ws, _| {
            let has =
                |t: &Tab| matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| &p.view == v));
            ws.tabs.iter().any(has)
        })
    }

    fn split_tab(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> (usize, Entity<TerminalView>, Entity<TerminalView>) {
        let (ti, a) = quiet_tab(ws, cx);
        let b = in_main_window(ws, cx, |ws, window, cx| {
            let pane = local_pane(ws, false, window, cx);
            let view = pane.view.clone();
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) {
                t.panes.push(pane);
            }
            view
        });
        cx.run_until_parked();
        (ti, a, b)
    }

    /// The Files of the pane at tab `ti`: an upload runs.
    fn files_at_work(
        ws: &Entity<Workspace>,
        v: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> Entity<crate::file_conn::FileConn> {
        attach_dirty(ws, v, cx);
        let files = ws.read_with(cx, |ws, _| {
            let ti = ws.tab_of_view(v).expect("an open tab");
            match &ws.tabs[ti] {
                Tab::Terminal(t) => t.panes[0].conn.clone().expect("its files"),
                _ => panic!("a terminal"),
            }
        });
        files.update(cx, |c, _| {
            c.edits.items.clear();
            let upload = vec![(1, "image.iso".into(), 1 << 30)];
            let copy = myxterm_files::Mode::Copy;
            c.transfers.started(upload, true, copy, "/srv".into());
        });
        files
    }

    #[test]
    fn an_ended_tab_asks_while_its_files_are_copied() {
        in_profile("workspace::tab_window::ui_tests::closed_while_copying");
    }

    /// The session has ended, an upload of its Files goes on: closing the tab, or that pane of a split, would stop it. The
    /// Close button of its bar asks as well.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_ended_tab_asks_while_its_files_are_copied"]
    fn closed_while_copying(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        for (split, by_bar) in [(false, false), (false, true), (true, false), (true, true)] {
            let v = if split {
                split_tab(&ws, cx).1
            } else {
                quiet_tab(&ws, cx).1
            };
            let files = files_at_work(&ws, &v, cx);
            v.update(cx, |v, cx| v.drop_for_test(cx));
            let close = |cx: &mut VisualTestContext| {
                if by_bar {
                    v.update(cx, |_, cx| cx.emit(TerminalEvent::CloseRequested));
                } else {
                    in_main_window(&ws, cx, |ws, window, cx| {
                        ws.request_close_pane(v.clone(), window, cx)
                    });
                }
                cx.run_until_parked();
            };
            close(cx);
            let body = question(&ws, cx).expect("a question").body;
            assert!(body.contains("1 transfer in progress"), "{split}: {body}");
            // It ends while the question is open.
            files.update(cx, |c, _| c.transfers.active.clear());
            let body = question(&ws, cx).expect("still open").body;
            assert_eq!(body, "Nothing is running there any more.", "{split}");
            ws.update(cx, |ws, _| ws.drop_pending_close());
            close(cx);
            assert!(question(&ws, cx).is_none() && !is_open(&ws, &v, cx));
        }
        // "Confirm closing live sessions" is off: PROD asks all the same, and says so.
        ws.update(cx, |ws, _| ws.confirm_close = false);
        for prod in [true, false] {
            let (ti, v) = quiet_tab(&ws, cx);
            let files = files_at_work(&ws, &v, cx);
            let env = prod.then(|| "prod".to_string());
            files.update(cx, |c, cx| c.set_environment(env, cx));
            v.update(cx, |v, cx| v.drop_for_test(cx));
            // The question before quitting says it as well.
            let named = ws.read_with(cx, |ws, cx| ws.quit_work(cx).prod);
            assert!(!prod || named == ["ops@files.example"], "{named:?}");
            in_main_window(&ws, cx, |ws, window, cx| {
                ws.request_close(vec![ti], window, cx)
            });
            cx.run_until_parked();
            let asked = question(&ws, cx);
            assert_eq!(asked.as_ref().map(|s| s.prod), prod.then_some(true));
            assert!(!prod || asked.expect("asked").tail.contains("ops@files.example"));
            assert_eq!(is_open(&ws, &v, cx), prod);
            ws.update(cx, |ws, _| ws.drop_pending_close());
        }
    }

    #[test]
    fn a_commander_over_a_closing_tab_is_named() {
        in_profile("workspace::tab_window::ui_tests::commander_over_a_tab");
    }

    /// A Commander tab uses the connection of its terminal: closing the terminal cuts off what is copied there, and the
    /// question says so. Closing only the Commander tab cuts off nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_commander_over_a_closing_tab_is_named"]
    fn commander_over_a_tab(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let (_, v) = quiet_tab(&ws, cx);
        let files = files_at_work(&ws, &v, cx);
        let at = in_main_window(&ws, cx, |ws, _, cx| {
            let fc = files.clone();
            let c = cx.new(|cx| CommanderView::new(fc, v.downgrade(), "db".into(), cx));
            ws.push_tab(MAIN_STRIP, Tab::Commander(c))
        });
        ws.read_with(cx, |ws, cx| {
            let ti = ws.tab_of_view(&v).expect("its tab");
            let work = ws.closing_work(&[ti], None, cx);
            assert_eq!((work.transfers, work.commanders.len()), (1, 1));
            let both = ws.closing_work(&[ti, at], None, cx);
            assert_eq!((both.transfers, both.commanders.len()), (1, 0));
            assert!(ws.closing_work(&[at], None, cx).is_empty());
        });
        // The shell has ended, the copy goes on.
        v.update(cx, |v, cx| v.drop_for_test(cx));
        ws.read_with(cx, |ws, cx| {
            let ti = ws.tab_of_view(&v).expect("its tab");
            let work = ws.closing_work(&[ti], None, cx);
            assert_eq!((work.transfers, work.commanders.len()), (1, 0));
        });
        // An upload that waits for "replace it in place?" is work, too.
        files.update(cx, |c, _| {
            c.transfers.active.clear();
            c.in_place.push(crate::file_conn::InPlaceAsk {
                id: 1,
                name: "startup.cfg".into(),
                target: "/cfg/startup.cfg".into(),
                reason: "SCP writes straight onto the file name".into(),
                local: "startup.cfg".into(),
                remote_dir: "/cfg".into(),
            });
        });
        ws.read_with(cx, |ws, cx| {
            let ti = ws.tab_of_view(&v).expect("its tab");
            assert_eq!(ws.closing_work(&[ti], None, cx).transfers, 1);
            assert!(ws.close_asks(&[ti], cx));
            assert_eq!(ws.quit_work(cx).transfers, 1);
        });
    }

    #[test]
    fn a_tab_closed_in_one_window_answers_no_question_in_another() {
        in_profile("workspace::tab_window::ui_tests::asked_elsewhere");
    }

    /// The main window asks about the app or about a pane; the close shortcut closes an ended tab in another window.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_tab_closed_in_one_window_answers_no_question_in_another"]
    fn asked_elsewhere(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (_, a, b) = split_tab(&ws, cx);
        for quit in [true, false] {
            let (ti, ended) = quiet_tab(&ws, cx);
            ended.update(cx, |v, cx| v.drop_for_test(cx));
            let (w, _) = detach(&ws, ti, cx);
            in_main_window(&ws, cx, |ws, window, cx| match quit {
                true => {
                    ws.request_quit(window, cx);
                }
                false => ws.request_close_pane(a.clone(), window, cx),
            });
            cx.run_until_parked();
            let asked = question(&ws, cx).expect("a question").title;
            let before = quits();
            VisualTestContext::from_window(w, &cx.cx).dispatch_action(crate::CloseTab);
            cx.run_until_parked();
            assert_eq!(quits(), before, "nobody said yes");
            assert!(!is_open(&ws, &ended, cx), "its own tab closed");
            assert!(is_open(&ws, &a, cx) && is_open(&ws, &b, cx));
            let now = question(&ws, cx).expect("still a question").title;
            assert_eq!(now, asked, "about the same thing");
            in_main_window(&ws, cx, |ws, window, cx| ws.confirm_pending(window, cx));
            cx.run_until_parked();
            assert_eq!(quits() - before, usize::from(quit), "yes does what it says");
            assert_eq!(is_open(&ws, &a, cx), quit);
            assert!(!ws.read_with(cx, |ws, _| ws.pending_quit || ws.pending_pane.is_some()));
        }
    }

    /// SESS-138, discussion #464: a tab whose session the user leaves.
    mod leaving {
        use super::*;
        use myxterm_terminal::end::EndKind::{self, *};

        /// A key goes down, or repeats; `marked`: the platform says that it does (not on X11).
        fn key_down(key: &'static str, marked: bool, cx: &mut VisualTestContext) {
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse(key).expect("a key"),
                is_held: marked,
                prefer_character_input: false,
            });
            cx.run_until_parked();
        }

        fn key_up(key: &'static str, cx: &mut VisualTestContext) {
            let keystroke = gpui::Keystroke::parse(key).expect("a key");
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.run_until_parked();
        }

        fn press(key: &'static str, cx: &mut VisualTestContext) {
            key_down(key, false, cx);
            key_up(key, cx);
        }

        /// The tab of `v` comes to the front of the main window, and `v` has the keyboard.
        fn type_in(ws: &Entity<Workspace>, v: &Entity<TerminalView>, cx: &mut VisualTestContext) {
            in_main_window(ws, cx, |ws, window, cx| {
                window.activate_window();
                let has =
                    |t: &Tab| matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| &p.view == v));
                let ti = ws.tabs.iter().position(has).expect("an open tab");
                if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) {
                    t.focused = t.panes.iter().position(|p| &p.view == v).unwrap_or(0);
                }
                ws.activate(ti, window, cx);
                let f = v.read(cx).focus_handle(cx);
                window.focus(&f, cx);
            });
            cx.run_until_parked();
        }

        /// What the session behind `s` got so far, once its writer thread had time; from now on it counts anew.
        fn got(s: &Scripted, cx: &mut VisualTestContext) -> String {
            for _ in 0..15 {
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let got = std::mem::take(&mut *s.written.lock().expect("written"));
            String::from_utf8_lossy(&got).into_owned()
        }

        /// The session of `v` ends as [`TerminalView::end_for_test`] says.
        fn end(v: &Entity<TerminalView>, kind: EndKind, reason: &str, cx: &mut VisualTestContext) {
            v.update(cx, |v, cx| v.end_for_test(kind, reason, cx));
            cx.run_until_parked();
        }

        #[test]
        fn a_tab_closes_when_its_session_is_left_if_the_user_wants_that() {
            in_profile("workspace::tab_window::ui_tests::leaving::at_once");
        }

        #[gpui::test]
        #[ignore = "runs in a throw-away profile, started by a_tab_closes_when_its_session_is_left_if_the_user_wants_that"]
        fn at_once(cx: &mut TestAppContext) {
            cx.executor().allow_parking();
            let (ws, cx) = open(cx, 0);
            let ctrl_d = |cx: &mut VisualTestContext| press("ctrl-d", cx);
            let mut closes =
                |on: bool, kind, reason: &str, leave: &dyn Fn(&mut VisualTestContext)| {
                    let s = scripted_tab(&ws, cx);
                    type_in(&ws, &s.view, cx);
                    // The tab before this one closed long ago.
                    ws.update(cx, |ws, cx| {
                        ws.close_on_exit = on;
                        crate::held_key::rested(cx);
                    });
                    leave(cx);
                    let sent = got(&s, cx);
                    let typed = sent.ends_with(['\r', '\u{4}']);
                    assert_eq!(typed, !sent.is_empty(), "{sent:?}");
                    end(&s.view, kind, reason, cx);
                    (typed, !is_open(&ws, &s.view, cx))
                };
            let done = "exit code 130";
            // (something was typed there, the tab closed)
            let (stays, gone) = ((true, false), (true, true));
            assert_eq!(
                closes(false, Exited, done, &ctrl_d),
                stays,
                "off by default"
            );
            assert_eq!(closes(true, Exited, done, &ctrl_d), gone, "any status");
            let exit = |cx: &mut VisualTestContext| {
                cx.simulate_keystrokes("e x i t");
                press("enter", cx);
            };
            assert_eq!(closes(true, Exited, done, &exit), gone, "exit");
            let reads = |cx: &mut VisualTestContext| {
                exit(cx);
                press("shift-pageup", cx);
            };
            assert_eq!(closes(true, Exited, done, &reads), stays, "still reads");
            let line = |cx: &mut VisualTestContext| {
                cx.simulate_keystrokes("l s");
                press("enter", cx);
            };
            assert_eq!(closes(true, Exited, done, &line), stays, "any other line");
            let timeout = closes(true, Exited, done, &|_| {});
            assert_eq!(timeout, (false, false), "the server's idle timeout");
            for (kind, reason) in [
                (Exited, "killed by signal 9"),
                (Exited, "the remote shell was killed by HUP"),
                (Lost, "connection lost"),
                (Failed, "failed"),
                (ByUser, "disconnected"),
            ] {
                assert_eq!(closes(true, kind, reason, &ctrl_d), stays, "{reason}");
            }
            // The switch is written, and a new start has it on.
            ws.update(cx, |ws, _| ws.save_settings());
            assert!(crate::app_settings::load().0.close_tab_on_exit);
            let next = in_main_window(&ws, cx, |_, window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            });
            assert!(next.read_with(cx, |ws, _| ws.close_on_exit));
            drop(next);
            // Only that pane of a split.
            let (_, a, b) = split_tab(&ws, cx);
            type_in(&ws, &a, cx);
            a.update(cx, |v, _| v.typed_for_test());
            end(&a, Exited, done, cx);
            assert!(!is_open(&ws, &a, cx) && is_open(&ws, &b, cx));
        }

        #[test]
        fn a_tab_that_is_still_needed_stays_open() {
            in_profile("workspace::tab_window::ui_tests::leaving::but_needed");
        }

        /// Its files are copied or edited, an interrupted download waits for Retry, it isn't in front, its window isn't, or the
        /// last key is long ago: nothing closes by itself.
        #[gpui::test]
        #[ignore = "runs in a throw-away profile, started by a_tab_that_is_still_needed_stays_open"]
        fn but_needed(cx: &mut TestAppContext) {
            let (ws, cx) = open(cx, 0);
            ws.update(cx, |ws, _| ws.close_on_exit = true);
            for why in [
                "upload",
                "edited",
                "interrupted",
                "cut",
                "waits",
                "another tab",
                "another window",
                "long ago",
                "nothing",
            ] {
                let (_, v) = quiet_tab(&ws, cx);
                let files = matches!(why, "upload" | "edited" | "interrupted" | "cut" | "waits");
                let conn = files.then(|| files_at_work(&ws, &v, cx));
                let other = quiet_tab(&ws, cx).1;
                type_in(&ws, if why == "another tab" { &other } else { &v }, cx);
                if why == "another window" {
                    cx.deactivate_window();
                    cx.run_until_parked();
                }
                v.update(cx, |v, _| v.typed_for_test());
                // The built-in engine's link goes before the terminal says that it ended.
                let gone = myxterm_files::Event::Unavailable {
                    reason: "the SSH connection ended".into(),
                };
                if let Some(conn) = &conn {
                    conn.update(cx, |c, cx| match why {
                        "edited" => {
                            c.transfers = Default::default();
                            let origin = crate::edit_copy::Origin {
                                host: c.label.clone(),
                                server_name: None,
                            };
                            c.edits
                                .start("/etc/a.conf", "a.conf", origin)
                                .expect("copy");
                        }
                        "interrupted" => {
                            c.transfers.active.clear();
                            c.interrupted_for_test(40 << 30);
                            c.transfers.last_end = None;
                        }
                        "cut" => c.event_for_test(gone, cx),
                        "waits" => {
                            c.transfers.active.clear();
                            c.in_place.push(crate::file_conn::InPlaceAsk {
                                id: 1,
                                name: "a.cfg".into(),
                                target: "/cfg/a.cfg".into(),
                                reason: "SCP writes straight onto the file name".into(),
                                local: "a.cfg".into(),
                                remote_dir: "/cfg".into(),
                            });
                            c.event_for_test(gone, cx);
                        }
                        _ => {}
                    });
                }
                if why == "long ago" {
                    v.update(cx, |v, _| v.long_since_typed_for_test());
                }
                end(&v, Exited, "exit code 0", cx);
                assert_eq!(is_open(&ws, &v, cx), why != "nothing", "{why}");
                let asks = ws.read_with(cx, |ws, _| {
                    ws.pending_close.is_some() || ws.edits_guard.is_some()
                });
                assert!(!asks, "{why}: nor does it ask");
                let note = v.read_with(cx, |v, _| v.strip_note_for_test());
                assert_eq!(note.is_some(), files, "{why}: {note:?}");
            }
        }

        #[test]
        fn what_is_typed_on_goes_nowhere() {
            in_profile("workspace::tab_window::ui_tests::leaving::typed_on");
        }

        /// `exit` closed a tab, and the user, who thought they were in a shell within the shell, types on: no key, committed
        /// text or paste is for the terminal in front now, until typing has paused, or a click.
        #[gpui::test]
        #[ignore = "runs in a throw-away profile, started by what_is_typed_on_goes_nowhere"]
        fn typed_on(cx: &mut TestAppContext) {
            cx.executor().allow_parking();
            // As the program: key bindings run before the key listeners.
            cx.update(|cx| {
                crate::bindings(cx);
                crate::text_input::bind_keys(cx);
                crate::held_key::watch_keys(cx);
            });
            let (ws, cx) = open(cx, 1);
            ws.update(cx, |ws, _| ws.close_on_exit = true);
            let next = scripted_tab(&ws, cx);
            let leave = |cx: &mut VisualTestContext| {
                let left = scripted_tab(&ws, cx);
                type_in(&ws, &left.view, cx);
                key_down("ctrl-d", false, cx);
                end(&left.view, Exited, "exit code 0", cx);
                assert!(!is_open(&ws, &left.view, cx), "closed at once");
                ws.read_with(cx, |ws, _| match &ws.tabs[ws.active_of(MAIN_STRIP)] {
                    Tab::Terminal(t) => assert_eq!(t.pane().view, next.view, "in front now"),
                    _ => panic!("a terminal"),
                });
            };
            let rested =
                |cx: &mut VisualTestContext| cx.update(|_, cx| crate::held_key::rested(cx));
            leave(cx);
            // The key that left is still down, and comes again.
            key_down("ctrl-d", true, cx);
            key_up("ctrl-d", cx);
            press("ctrl-d", cx);
            press("enter", cx);
            cx.simulate_keystrokes("r m space x escape ctrl-c up tab");
            // From an input method, without a key.
            let commit = |cx: &mut VisualTestContext| {
                next.view.update_in(cx, |v, window, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(v, None, "y", window, cx)
                });
            };
            commit(cx);
            // Composing is typing, too: the commit after it is still held.
            let quiet =
                |cx: &mut VisualTestContext| cx.update(|_, cx| crate::held_key::quiet_for(500, cx));
            let compose = |cx: &mut VisualTestContext| {
                next.view.update_in(cx, |v, window, cx| {
                    use gpui::EntityInputHandler as _;
                    v.replace_and_mark_text_in_range(None, "k", None, window, cx);
                    v.marked_text_range(window, cx).is_some()
                })
            };
            quiet(cx);
            assert!(!compose(cx));
            quiet(cx);
            commit(cx);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("z".into()));
            let paste = |cx: &mut VisualTestContext| {
                cx.dispatch_action(crate::Paste);
                cx.run_until_parked();
            };
            paste(cx);
            press("enter", cx);
            assert_eq!(got(&next, cx), "");
            // Typing has paused.
            rested(cx);
            cx.simulate_keystrokes("l s");
            commit(cx);
            paste(cx);
            press("ctrl-d", cx);
            assert_eq!(got(&next, cx), "lsyz\u{4}");
            // A click says where the next key goes.
            leave(cx);
            cx.simulate_keystrokes("a");
            let at = next.view.read_with(cx, |v, _| v.bounds_for_test());
            cx.simulate_click(at.expect("drawn").center(), gpui::Modifiers::none());
            cx.simulate_keystrokes("b");
            assert_eq!(got(&next, cx), "b");
            // Neither does Enter connect the host that is highlighted on the Hosts page.
            let id = ws.read_with(cx, |ws, _| ws.saved_entries()[0].id.clone());
            let hosts = |cx: &mut VisualTestContext| {
                in_main_window(&ws, cx, |ws, window, cx| {
                    ws.activate(0, window, cx);
                    ws.set_cursor(Some(crate::session_tree::Key::Session(id.clone())));
                });
                cx.run_until_parked();
            };
            hosts(cx);
            let tabs = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs.len());
            let before = tabs(cx);
            cx.update(|_, cx| crate::held_key::rest(cx));
            press("enter", cx);
            // These have bindings, on a page or in its fields, and are typing all the same.
            let filter = ws.read_with(cx, |ws, _| ws.home_filter.clone());
            let field = filter.read_with(cx, |f, cx| f.focus_handle(cx));
            filter.update(cx, |f, cx| f.set_text("ab", cx));
            cx.update(|window, cx| window.focus(&field, cx));
            cx.run_until_parked();
            // So is what an input method composes and commits.
            for _ in 0..2 {
                quiet(cx);
                filter.update_in(cx, |f, window, cx| {
                    use gpui::EntityInputHandler as _;
                    f.replace_and_mark_text_in_range(None, "k", None, window, cx);
                    f.replace_text_in_range(None, "k", window, cx);
                });
            }
            for key in ["backspace", "left", "tab", "ctrl-v", "enter"] {
                quiet(cx);
                press(key, cx);
                assert!(cx.update(|_, cx| crate::held_key::resting(cx)), "{key}");
                assert!(cx.update(|window, _| field.is_focused(window)), "{key}");
                assert_eq!(filter.read_with(cx, |f, _| f.text()), "ab", "{key}");
            }
            assert_eq!(tabs(cx), before, "nothing was opened");
            filter.update(cx, |f, cx| f.set_text("", cx));
            // A click on what covers the window counts as well.
            in_main_window(&ws, cx, |ws, window, cx| {
                ws.request_quit(window, cx);
            });
            cx.run_until_parked();
            assert!(cx.update(|_, cx| crate::held_key::resting(cx)));
            let size = cx.update(|window, _| window.viewport_size());
            let none = gpui::Modifiers::none();
            cx.simulate_click(gpui::point(size.width / 2.0, size.height / 2.0), none);
            assert!(!cx.update(|_, cx| crate::held_key::resting(cx)));
            press("escape", cx);
            hosts(cx);
            cx.update(|_, cx| crate::held_key::rest(cx));
            rested(cx);
            press("enter", cx);
            assert_eq!(tabs(cx), before + 1, "a while later it does");
        }
    }
}
