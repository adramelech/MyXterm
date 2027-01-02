//! The notification center (APP-005): what the toasts and banners of this run said, newest first, for a message that
//! went away before it was read. In memory only. The status bar shows its button once there is something in it, with
//! the number of problems not looked at yet; nothing here opens by itself or takes the keyboard.

use super::*;
use crate::page_scroll::ROOM;
use gpui::Role;
use std::collections::VecDeque;
use strips::WinId;
use toasts::Severity;

/// Notes kept; the oldest go first.
const MAX: usize = 100;

pub(crate) struct Note {
    pub id: u64,
    pub text: String,
    pub severity: Severity,
    /// The same text again right after counts up instead of filling the list.
    pub times: u32,
    at: jiff::Timestamp,
}

impl Note {
    fn clock(&self) -> String {
        let zone = jiff::tz::TimeZone::system();
        let (at, now) = (
            self.at.to_zoned_datetime(zone.clone()),
            jiff::Timestamp::now().to_zoned_datetime(zone),
        );
        let day = at.date() == now.date();
        at.strftime(if day { "%H:%M" } else { "%Y-%m-%d %H:%M" })
            .to_string()
    }
}

/// The notes of this run, the oldest first.
#[derive(Default)]
pub(crate) struct Notices {
    notes: VecDeque<Note>,
    seq: u64,
    /// Problems since the list was last open.
    pub unseen: usize,
}

impl gpui::Global for Notices {}

impl Notices {
    pub(crate) fn add(&mut self, text: &str, severity: Severity) {
        let at = jiff::Timestamp::now();
        match self.notes.back_mut() {
            Some(n) if n.text == text && n.severity == severity => {
                n.times += 1;
                n.at = at;
            }
            _ => {
                self.seq += 1;
                self.notes.push_back(Note {
                    id: self.seq,
                    text: text.to_owned(),
                    severity,
                    times: 1,
                    at,
                });
                if self.notes.len() > MAX {
                    self.notes.pop_front();
                }
            }
        }
        if severity == Severity::Warning {
            self.unseen = (self.unseen + 1).min(MAX);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.notes.len()
    }

    /// The `i`th from the newest.
    fn get(&self, i: usize) -> Option<&Note> {
        self.notes.iter().rev().nth(i)
    }

    fn remove(&mut self, id: u64) {
        self.notes.retain(|n| n.id != id);
    }
}

pub(crate) fn title() -> &'static str {
    tr!(ctx = "messages of this run", "Notifications")
}

pub(crate) struct Closed;

pub(crate) struct NoticesSheet {
    selected: usize,
    copied: Option<u64>,
    focus: FocusHandle,
    scroll: gpui::ScrollHandle,
}

impl gpui::EventEmitter<Closed> for NoticesSheet {}

impl NoticesSheet {
    fn new(cx: &mut Context<Self>) -> Self {
        NoticesSheet {
            selected: 0,
            copied: None,
            focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
        }
    }

    fn remove(&mut self, id: u64, cx: &mut Context<Self>) {
        let notices = cx.default_global::<Notices>();
        notices.remove(id);
        self.selected = self.selected.min(notices.len().saturating_sub(1));
        cx.notify();
    }

    fn copy(&mut self, id: u64, cx: &mut Context<Self>) {
        let text = (cx.default_global::<Notices>().notes.iter())
            .find(|n| n.id == id)
            .map(|n| n.text.clone());
        if let Some(text) = text {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            self.copied = Some(id);
            cx.notify();
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        let notices = cx.default_global::<Notices>();
        let last = notices.len().saturating_sub(1);
        let id = notices.get(self.selected).map(|n| n.id);
        match ev.keystroke.key.as_str() {
            "escape" => cx.emit(Closed),
            "down" => self.selected = (self.selected + 1).min(last),
            "up" => self.selected = self.selected.saturating_sub(1),
            "home" => self.selected = 0,
            "end" => self.selected = last,
            "delete" | "backspace" => id.into_iter().for_each(|id| self.remove(id, cx)),
            "c" if m.secondary(cx) && !m.shift && !m.alt => {
                id.into_iter().for_each(|id| self.copy(id, cx))
            }
            _ => return,
        }
        self.scroll.scroll_to_item(self.selected);
        cx.stop_propagation();
        cx.notify();
    }

    fn row(&self, i: usize, n: &Note, cx: &Context<Self>) -> gpui::AnyElement {
        let (id, warn) = (n.id, n.severity == Severity::Warning);
        let on = i == self.selected;
        let copied = self.copied == Some(id);
        let small = |name: &'static str, glyph: &'static str, label: &'static str| {
            focusable_flat(div().id((name, id as usize)))
                .role(Role::Button)
                .aria_label(label)
                .p_1()
                .flex_none()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .tooltip(crate::files_panel::tip(label, &[]))
                .child(icon(glyph, 14.0, color::TEXT_SECONDARY))
        };
        let kind = if warn {
            tr!(ctx = "notice kind", "Problem")
        } else {
            tr!(ctx = "notice kind", "Message")
        };
        div()
            .id(("notice", id as usize))
            .debug_selector(move || format!("notice-{i}"))
            .role(Role::ListItem)
            .aria_label(format!("{kind}, {}: {}", n.clock(), n.text))
            .aria_selected(on)
            .flex_none()
            .px_2()
            .py_1()
            .flex()
            .items_start()
            .gap_2()
            .rounded(px(size::R_MD))
            .when(on, |d| d.bg(c(color::SELECTED)))
            .on_click(cx.listener(move |v, _, window, cx| {
                v.selected = i;
                window.focus(&v.focus, cx);
                cx.notify();
            }))
            .child(div().pt(px(3.0)).flex_none().child(icon(
                if warn { "warning" } else { "info" },
                14.0,
                if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                },
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c(color::TEXT))
                    .child(n.text.clone()),
            )
            .when(n.times > 1, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(format!("×{}", n.times)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(n.clock()),
            )
            .child(
                small(
                    "notice-copy",
                    if copied { "check" } else { "copy" },
                    tr!("Copy this text"),
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.stop_propagation();
                    v.copy(id, cx)
                })),
            )
            .child(
                small("notice-remove", "close", tr!("Remove from the list")).on_click(cx.listener(
                    move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.remove(id, cx)
                    },
                )),
            )
            .into_any_element()
    }
}

impl Render for NoticesSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<gpui::AnyElement> = {
            let notes = cx.try_global::<Notices>().map(|n| n.notes.iter().rev());
            (notes.into_iter().flatten().enumerate())
                .map(|(i, n)| self.row(i, n, cx))
                .collect()
        };
        let empty = rows.is_empty();
        sheet_frame("notices-sheet", title(), &self.focus, 620.0)
                    .on_key_down(cx.listener(Self::on_key))
                    .child(if empty {
                        div()
                            .h(px(80.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(tr!("Nothing yet. Messages that went away by themselves are kept here until MyXterm quits."))
                            .into_any_element()
                    } else {
                        crate::page_scroll::tracked("notices-list-bar", div().w_full().min_h_0().flex().flex_col(), &self.scroll, div()
                            .id("notices-list")
                            .role(Role::List)
                            .min_h_0()
                            .max_h(px(380.0))
                            .overflow_y_scroll()
.pr(px(crate::page_scroll::ROOM))
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .children(rows)).into_any_element()
                    })
                    .footer(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .when(!empty, |d| {
                                d.child(
                                    Workspace::button("notices-clear", "trash", tr!(ctx = "notifications", "Clear all"), false)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            cx.default_global::<Notices>().notes.clear();
                                            v.selected = 0;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                Workspace::button("notices-close", "", tr!(ctx = "notifications", "Close"), false)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                            ),
                    )
            .finish()
    }
}

/// An open sheet: the window that draws it, and what had the keyboard before.
pub(super) struct OpenSheet {
    pub win: WinId,
    pub view: gpui::AnyView,
    /// What in it takes the keyboard now.
    pub focus: Box<dyn Fn(&App) -> FocusHandle>,
    pub back: Option<FocusHandle>,
}

/// The dimmed window with a card in it; the caller adds the keys and what is below the title. What doesn't fit into a
/// small window is scrolled to; nothing is pressed together (BUG-253).
pub(super) fn sheet_frame(
    id: &'static str,
    title: &'static str,
    focus: &FocusHandle,
    width: f32,
) -> Sheet {
    let body = div().id("sheet-body").w_full().min_h_0();
    Sheet {
        footer: None,
        scroll: None,
        body: body.overflow_y_scroll().flex().flex_col().gap_3(),
        card: div()
            .id(id)
            .debug_selector(move || id.into())
            .track_focus(focus)
            .role(Role::Dialog)
            .aria_label(title)
            .w(px(width))
            .max_w(gpui::relative(0.92))
            .max_h(gpui::relative(0.85))
            .p_4()
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::SEPARATOR_STRONG))
            .rounded(px(size::R_XL))
            .shadow(crate::theme::elevation(3))
            .flex()
            .flex_col()
            .gap_3()
            .text_size(px(size::UI_TEXT))
            .child(
                div()
                    .flex_none()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(title),
            ),
    }
}

/// See [`sheet_frame`].
pub(super) struct Sheet {
    card: gpui::Stateful<gpui::Div>,
    body: gpui::Stateful<gpui::Div>,
    footer: Option<gpui::AnyElement>,
    scroll: Option<gpui::ScrollHandle>,
}

impl Sheet {
    /// For a card whose key handler moves the keyboard with Tab and scrolls with `handle`.
    pub fn own_keys(mut self, handle: &gpui::ScrollHandle) -> Sheet {
        self.card = self.card.key_context(crate::keybinds::CARD_KEYS);
        self.scroll = Some(handle.clone());
        self
    }

    pub fn on_key_down(
        mut self,
        f: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Sheet {
        self.card = self.card.on_key_down(f);
        self
    }

    pub fn child(mut self, child: impl IntoElement) -> Sheet {
        let whole = div().w_full().flex_none().flex().flex_col().child(child);
        self.body = self.body.child(whole);
        self
    }

    /// The row of buttons at the end: always in view.
    pub fn footer(mut self, child: impl IntoElement) -> Sheet {
        self.footer = Some(div().w_full().flex_none().child(child).into_any_element());
        self
    }

    pub fn children(self, children: impl IntoIterator<Item = impl IntoElement>) -> Sheet {
        children.into_iter().fold(self, Sheet::child)
    }

    pub fn finish(self) -> gpui::Div {
        // The bar runs in the card's padding.
        let outer = div().min_h_0().mr(px(-ROOM)).flex().flex_col();
        let body = self.body.pr(px(ROOM));
        let body = match self.scroll {
            Some(h) => crate::page_scroll::tracked("sheet-bar", outer, &h, body.track_scroll(&h)),
            None => crate::page_scroll::block("sheet-bar", outer, body),
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(crate::theme::scrim())
            .occlude()
            .child(self.card.child(body).children(self.footer))
    }
}

impl Workspace {
    /// Keeps `text` in the list. A banner is kept once, when it appears ([`Self::keep_banners`]).
    pub(super) fn keep_note(&mut self, text: &str, severity: Severity, cx: &mut Context<Self>) {
        cx.default_global::<Notices>().add(text, severity);
    }

    /// Banners are set in many places, so what is about to be drawn is compared with what was drawn last.
    pub(super) fn keep_banners(&mut self, cx: &mut Context<Self>) {
        let now = [self.data_notice.clone(), self.banner.clone()];
        for (was, is) in self.banners_kept.iter().zip(&now) {
            if let Some(text) = is.as_ref().filter(|_| was != is) {
                cx.default_global::<Notices>().add(text, Severity::Warning);
            }
        }
        self.banners_kept = now;
    }

    pub(super) fn open_notices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Looked at: the button's number goes.
        cx.default_global::<Notices>().unseen = 0;
        let sheet = cx.new(NoticesSheet::new);
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }

    /// Shows `view` over the window until it says [`Closed`]; one at a time.
    pub(super) fn open_sheet<V: Render + gpui::EventEmitter<Closed>>(
        &mut self,
        view: Entity<V>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sheet.is_some() {
            return;
        }
        (self.menu, self.palette) = (None, None);
        let back = window.focused(cx).filter(|h| *h != self.menu_focus);
        let win = self.strips[self.strip_in(window)].win;
        window.focus(focus, cx);
        let sub = self.hub_subscribe(&view, cx, |ws, _, _: &Closed, window, cx| {
            match ws.sheet.take().and_then(|n| n.back) {
                // Not to the command box it was opened from, nor to a pane that ended meanwhile.
                Some(f) if f.is_rendered(window) => window.focus(&f, cx),
                _ => ws.refocus_active(window, cx),
            }
            cx.notify();
        });
        self._subs.push(sub);
        self.sheet = Some(OpenSheet {
            win,
            view: view.into(),
            focus: Box::new({
                let focus = focus.clone();
                move |_| focus.clone()
            }),
            back,
        });
        cx.notify();
    }

    /// Whether something in `window` waits for an answer over its tabs: a sheet, a question, an editor or a list. The
    /// search doesn't open over it, and the keys that change the tab or the pane do nothing: what is typed next would
    /// reach the host behind it (BUG-276). An agent's card isn't one, it comes unasked.
    pub(super) fn asks_in(&self, window: &Window) -> bool {
        let win = self.strips[self.strip_in(window)].win;
        self.sheet.as_ref().is_some_and(|s| s.win == win)
            || (self.history_sheet.is_some() && self.history_win == win)
            || (self.snip.sheet.is_some() && self.snip.win == win)
            || (self.pending_tabs().is_some() && self.sheet_win == win)
            || self.edits_guard.as_ref().is_some_and(|g| g.win == win)
            || self.tmux_pick.as_ref().is_some_and(|p| p.win == win)
            || self.teams.ask.as_ref().is_some_and(|p| p.win == win)
            || self.paste_pick.as_ref().is_some_and(|p| p.win == win)
            || self.server_pick.as_ref().is_some_and(|p| p.win == win)
            || self.containers.as_ref().is_some_and(|p| p.win == win)
            || self.hyperv.as_ref().is_some_and(|p| p.win == win)
            || self.conn_details.as_ref().is_some_and(|p| p.win == win)
            || self.term_ui.float.as_ref().is_some_and(|f| f.0 == win)
            || (win == WinId::MAIN
                && (self.editor.is_some()
                    || self.pw_sheet.is_some()
                    || self.moba_sheet.is_some()
                    || self.upd_sheet.is_some()
                    || self.wsp.sheet.is_some()
                    || self.tree.confirm.is_some()
                    || self.tree.picker.is_some()
                    || self.tree.icon_pick.is_some()))
    }

    /// What is typed goes to the sheet that `window` shows, never to a tab behind it (BUG-276), also when a tab
    /// comes to the front by itself or a menu closes. `moved`: another tab is in front, so the keyboard doesn't
    /// return to the old one when the sheet closes.
    pub(super) fn keep_sheet(
        &mut self,
        moved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let win = self.strips[self.strip_in(window)].win;
        let main = win == WinId::MAIN;
        let mut none = None;
        let (focus, back) = if let Some(s) = self.sheet.as_mut().filter(|s| s.win == win) {
            ((s.focus)(cx), &mut s.back)
        } else if let Some((s, back)) =
            (self.history_sheet.as_mut()).filter(|_| self.history_win == win)
        {
            (s.focus_handle(cx), back)
        } else if let Some((s, back)) = (self.snip.sheet.as_mut()).filter(|_| self.snip.win == win)
        {
            (s.focus_handle(cx), back)
        } else if let Some(o) = self.teams.ask.as_mut().filter(|o| o.win == win) {
            (o.sheet.focus_handle(cx), &mut o.back)
        } else if let Some((s, back)) = self.pw_sheet.as_mut().filter(|_| main) {
            (s.focus_handle(cx), back)
        } else if let Some((s, back)) = self.moba_sheet.as_mut().filter(|_| main) {
            (s.focus_handle(cx), back)
        } else if let Some(e) = self.editor.as_ref().filter(|_| main) {
            // It gives the keyboard to the tab in front when it closes.
            (e.focus_handle(cx), &mut none)
        } else if main && self.tree.confirm.is_some() {
            (self.tree.confirm_focus.clone(), &mut none)
        } else if let Some(p) = self.tree.picker.as_ref().filter(|_| main) {
            (p.input.focus_handle(cx), &mut none)
        } else if let Some(p) = self.tree.icon_pick.as_ref().filter(|_| main) {
            (p.picker.focus_handle(cx), &mut none)
        } else if self.pending_tabs().is_some() && self.sheet_win == win
            || self.upd_sheet.is_some() && main
        {
            (self.close_focus.clone(), &mut none)
        } else if let Some(g) = self.edits_guard.as_ref().filter(|g| g.win == win) {
            (g.focus.clone(), &mut none)
        } else if let Some(s) = self.wsp.sheet.as_mut().filter(|_| main) {
            s.keyboard(cx)
        } else if let Some(p) = self.containers.as_ref().filter(|p| p.win == win) {
            (p.panel.focus_handle(cx), &mut none)
        } else if let Some(p) = self.conn_details.as_ref().filter(|p| p.win == win) {
            (p.panel.focus_handle(cx), &mut none)
        } else if let Some(p) = self.tmux_pick.as_ref().filter(|p| p.win == win) {
            (p.picker.focus_handle(cx), &mut none)
        } else if let Some(p) = self.paste_pick.as_ref().filter(|p| p.win == win) {
            (p.picker.focus_handle(cx), &mut none)
        } else if let Some(p) = self.server_pick.as_ref().filter(|p| p.win == win) {
            (p.picker.focus_handle(cx), &mut none)
        } else if let Some((_, p, _)) = self.term_ui.float.as_ref().filter(|f| f.0 == win) {
            (p.focus_handle(cx), &mut none)
        } else {
            return false;
        };
        if moved {
            *back = None;
        }
        if !focus.contains_focused(window, cx) {
            window.focus(&focus, cx);
        }
        true
    }

    /// A list that hung over the tabs has closed; `had`: with the keyboard in it. Unless the click that closed it has given
    /// the keyboard to another pane or field, the terminal it was opened `from` has it again, or the one in front if that
    /// isn't on screen any more.
    pub(super) fn list_closed(
        &mut self,
        had: bool,
        from: Option<&Entity<TerminalView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if !had && !self.keyboard_is_free(window, cx) || self.keep_sheet(false, window, cx) {
            return;
        }
        let here = self.active_in(window);
        match from.filter(|v| self.tab_of_view(v) == Some(here)) {
            Some(v) => window.focus(&v.focus_handle(cx), cx),
            None => self.refocus_active(window, cx),
        }
    }

    pub(super) fn keyboard_is_free(&self, window: &Window, cx: &App) -> bool {
        let root = self.root_focus(window);
        window.focused(cx).is_none_or(|f| f == root)
    }

    pub(super) fn sheet_in(&self, win: WinId) -> Option<gpui::AnyView> {
        (self.sheet.as_ref())
            .filter(|n| n.win == win)
            .map(|n| n.view.clone())
    }

    /// The status bar's button: there once something was said, with the number of problems not looked at.
    pub(super) fn notices_button(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (len, unseen) = cx
            .try_global::<Notices>()
            .map_or((0, 0), |n| (n.len(), n.unseen));
        if len == 0 {
            return None;
        }
        let name: gpui::SharedString = if unseen == 0 {
            title().into()
        } else {
            trn!(
                n = unseen,
                one = "Notifications: {n} new problem",
                other = "Notifications: {n} new problems"
            )
            .into()
        };
        Some(
            focusable_flat(div().id("notices-button"))
                .debug_selector(|| "notices-button".into())
                .role(Role::Button)
                .aria_label(name.clone())
                .h(px(20.0))
                .px_1()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .tooltip(crate::files_panel::tip(name, &[]))
                // The keyboard stays where the list gives it back to.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(|ws, _, window, cx| ws.open_notices(window, cx)))
                .child(icon(
                    if unseen == 0 { "list" } else { "warning" },
                    12.0,
                    if unseen == 0 {
                        color::TEXT_TERTIARY
                    } else {
                        color::WARN
                    },
                ))
                .when(unseen > 0, |d| {
                    d.child(div().text_color(c(color::WARN)).child(unseen.to_string()))
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;
