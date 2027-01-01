//! The window "a new version is available" (owner, 2027-01-01): in the middle of the main window, once per version, in
//! place of the former toast. It shows the version in use, the signed plain-text list of changes and a link to all of
//! them, with Update, Later (also Esc) and Skip this version.
//!
//! - **Whether** it comes is decided in the update crate ([`myxterm_update::state::State::window_due`]). Here is only
//!   what has the screen: it waits for a sheet, a menu, a question in a pane (sign-in, host key, paste), for tabs with a
//!   PROD pane, for tabs that ask for themselves or draw over MyXterm (remote desktops, web pages, agents, forms), and for
//!   a pause of whoever types in the terminal in front ([`QUIET`]). Once it is there, typing doesn't send it away.
//! - **Typing stays where it is**: it takes the keyboard only when nothing has it, or when the user says so in the command
//!   box ([`Workspace::update_window_answer`]), and what lies behind stays usable. A
//!   click or key that was meant for the place where it came up presses nothing ([`CameUp`]).
//! - **Seen** is what was drawn in the active window. The Updates tab shows the same offer, so that counts, too.
// The Flatpak and App Store builds (no `update-checker`) never have an offer to show.
#![cfg_attr(not(feature = "update-checker"), allow(dead_code, unused_imports))]

use super::*;
use crate::held_key::CameUp;
use crate::select_text::{list_text, page_text};
use crate::updates::{NOTES_MAX, Phase, window_title};
use myxterm_update::target::Method;
use std::time::Duration;

const WINDOW: &str = "updates-window";

/// How long after the first frame: the tabs of the last time are back then, and the keyboard is where it belongs.
const READY_AFTER: Duration = Duration::from_secs(1);

/// Without a key in the terminal for this long, nobody is in the middle of a line (review 1.0.2 S4).
const QUIET: Duration = Duration::from_secs(10);

pub(crate) struct UpdateWindow {
    version: String,
    /// Takes the keyboard when it comes up and nothing else has it.
    focus: FocusHandle,
    came_up: CameUp,
    /// It was drawn in the last frame.
    drawn: bool,
    /// Nothing lies over it: Esc is for it.
    top: bool,
}

impl Workspace {
    /// Called once, at the first frame.
    pub(super) fn update_window_when_ready(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(READY_AFTER).await;
            let _ = ws.update(cx, |ws, cx| {
                ws.upd_win_ready = true;
                if ws.upd.offer().is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The tab in front leaves it the middle of the window: no question, form, remote desktop or web page there, and
    /// nothing in production, where somebody may have to read every line (review 1.0.2 S4).
    fn update_window_fits(&self, cx: &App) -> bool {
        match self.tabs.get(self.active_of(MAIN_STRIP)) {
            None
            | Some(Tab::Home | Tab::Settings | Tab::About(_) | Tab::Help(_) | Tab::Cold(_)) => true,
            Some(Tab::Terminal(t)) => !t.panes.iter().any(|p| {
                self.pane_is_prod(p, cx)
                    || p.view.read(cx).has_question(cx)
                    || p.files
                        .as_ref()
                        .is_some_and(|f| f.read(cx).has_question(cx))
            }),
            _ => false,
        }
    }

    /// How long the terminal in front still has to be without a key.
    fn update_window_typing(&self, cx: &App) -> Option<Duration> {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(MAIN_STRIP)) else {
            return None;
        };
        let quiet = (t.panes.iter().filter_map(|p| p.view.read(cx).quiet_for(cx))).min()?;
        QUIET.checked_sub(quiet).filter(|rest| !rest.is_zero())
    }

    /// Draws again in `rest`, when the pause may be long enough. One timer at most, and only while the window waits.
    fn update_window_look_in(&mut self, rest: Duration, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.upd_win_look, true) {
            return;
        }
        cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(rest).await;
            let _ = ws.update(cx, |ws, cx| {
                ws.upd_win_look = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// The window for this frame of the main window, if it is to be seen. `busy`: a sheet, a menu or a list is drawn.
    pub(super) fn update_window(
        &mut self,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let Some(offer) = self.upd.offer().filter(|_| self.upd_win_ready) else {
            self.upd_win = None;
            return None;
        };
        let active = window.is_window_active();
        if matches!(
            self.tabs.get(self.active_of(MAIN_STRIP)),
            Some(Tab::Updates)
        ) {
            self.upd_win = None;
            if active && self.upd.window_due(&offer, false) {
                self.upd.window_seen(&offer);
            }
            return None;
        }
        let fits = self.update_window_fits(cx);
        // A newer version took the place of the one it is about.
        if self
            .upd_win
            .as_ref()
            .is_some_and(|w| w.version != offer.version.to_string())
        {
            self.upd_win = None;
        }
        if self.upd_win.is_none() && !self.upd.window_due(&offer, busy || !fits) {
            return None;
        }
        if fits
            && self.upd_win.as_ref().is_none_or(|w| !w.drawn)
            && let Some(rest) = self.update_window_typing(cx)
        {
            self.update_window_look_in(rest, cx);
            return None;
        }
        if self.upd_win.is_none() {
            self.upd_win = Some(UpdateWindow {
                version: offer.version.to_string(),
                // First of its own buttons in the order of Tab.
                focus: cx.focus_handle().tab_index(0).tab_stop(true),
                came_up: CameUp::default(),
                drawn: false,
                top: true,
            });
        }
        let now = cx.background_executor().now();
        let w = self.upd_win.as_mut()?;
        w.top = !busy;
        let (focus, new) = (w.focus.clone(), fits && !w.drawn);
        w.drawn = fits;
        if new {
            w.came_up.shown(true, now);
        }
        if !fits {
            // A question came up in the pane behind it.
            if focus.contains_focused(window, cx) {
                self.refocus_active(window, cx);
            }
            return None;
        }
        if new && !busy && window.focused(cx).is_none_or(|f| f == self.focus) {
            window.focus(&focus, cx);
        }
        if active && self.upd.window_due(&offer, false) {
            self.upd.window_seen(&offer);
        }
        self.update_window_box(&offer, focus, cx)
    }

    /// Whether this press was meant for what was there before the window came up.
    fn update_window_early(&mut self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        (self.upd_win.as_mut()).is_none_or(|w| w.came_up.takes_no_key(now))
    }

    fn update_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.upd_win.take() else { return };
        // Answered is seen, whatever the system says about which window is active.
        if let Some(offer) = self.upd.offer() {
            self.upd.window_seen(&offer);
        }
        if w.focus.contains_focused(window, cx) {
            self.refocus_active(window, cx);
        }
        cx.notify();
    }

    /// It is on screen, maybe under a menu or the command box.
    pub(super) fn update_window_there(&self) -> bool {
        self.upd_win.as_ref().is_some_and(|w| w.drawn)
    }

    /// The command box's way to it for somebody whose keyboard is in a terminal: from here Tab and Enter press its
    /// buttons, and Esc is Later.
    pub(super) fn update_window_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(w) = self.upd_win.as_ref().filter(|w| w.drawn) {
            window.focus(&w.focus, cx);
            cx.notify();
        }
    }

    /// It is there and nothing lies over it.
    pub(super) fn update_window_on_top(&self) -> bool {
        self.upd_win.as_ref().is_some_and(|w| w.drawn && w.top)
    }

    /// Esc that nothing in front took (a terminal and a field with something to end take it): Later.
    pub(super) fn update_window_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &ev.keystroke;
        if k.key == "escape" && !k.modifiers.modified() && self.update_window_on_top() {
            cx.stop_propagation();
            if !self.update_window_early(cx) {
                self.update_window_close(window, cx);
            }
        }
    }

    /// Update: what the Updates tab's button does, with that tab in front for the progress and for what goes wrong.
    fn update_window_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = matches!(self.upd.phase, Phase::Ready { .. });
        self.update_window_close(window, cx);
        self.updates_download(ready, cx);
        if !ready {
            self.open_updates(window, cx);
        }
    }

    #[cfg(not(feature = "update-checker"))]
    fn update_window_box(
        &self,
        _: &myxterm_update::decision::Offer,
        _: FocusHandle,
        _: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        None
    }

    #[cfg(feature = "update-checker")]
    fn update_window_box(
        &self,
        offer: &myxterm_update::decision::Offer,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let f = self.upd.found.as_ref()?;
        let r = &f.verified.release;
        let security = offer.security_relevant();
        let title = window_title(offer);
        let method = self.upd.method();
        let ready = matches!(self.upd.phase, Phase::Ready { .. });
        // Every button of the window: not for a press that was aimed at what was there before.
        let press = |act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            cx.listener(move |ws, _: &gpui::ClickEvent, window, cx| {
                if !ws.update_window_early(cx) {
                    act(ws, window, cx)
                }
            })
        };
        let skip = Self::button_kind(
            "upd-win-skip",
            "",
            Self::skip_label(security),
            ButtonKind::Ghost,
        )
        .debug_selector(|| "upd-win-skip".into())
        .on_click(press(|ws, window, cx| {
            ws.upd.skip();
            ws.update_window_close(window, cx);
        }));
        let later = Self::button_kind(
            "upd-win-later",
            "",
            tr!(ctx = "update window", "Later"),
            ButtonKind::Secondary,
        )
        .debug_selector(|| "upd-win-later".into())
        .on_click(press(Self::update_window_close));
        let update = method.downloads().then(|| {
            let label = if ready {
                Self::restart_label()
            } else {
                tr!(ctx = "update window", "Update")
            };
            Self::button_kind("upd-win-update", "arrow-down", label, ButtonKind::Primary)
                .debug_selector(|| "upd-win-update".into())
                .on_click(press(Self::update_window_install))
        });
        // This copy can't replace itself: the advice of the Updates tab.
        let advice = (!method.downloads()).then(|| {
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(self.updates_advice(WINDOW, 1, f, &method, cx))
        });
        // Signed plain text only, with the caps of the Updates tab.
        let lines: Vec<_> = r
            .notes
            .lines()
            .take(NOTES_MAX)
            .enumerate()
            .map(|(n, l)| {
                let line = list_text(WINDOW, 2, l.to_string()).nth(n);
                // A line that wraps keeps its height when the list scrolls.
                div().flex_none().min_h(px(16.0)).child(line)
            })
            .collect();
        let notes = (!lines.is_empty()).then(|| {
            crate::page_scroll::block(
                "upd-win-notes-bar",
                div()
                    .debug_selector(|| "upd-win-notes".into())
                    .min_h(px(48.0))
                    .max_h(px(320.0))
                    .flex()
                    .flex_col()
                    .rounded(px(size::R_MD))
                    .bg(c(color::APP)),
                div()
                    .id("upd-win-notes")
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .pr(px(crate::page_scroll::ROOM))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(lines),
            )
        });
        let all = r.notes_url.as_ref().map(|u| {
            let url = u.to_string();
            let tip = crate::offline::own_link_tip(&url);
            focusable_flat(div().id("upd-win-all"))
                .debug_selector(|| "upd-win-all".into())
                .flex_none()
                .px_1()
                .mx(px(-4.0))
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .text_color(c(color::ACCENT))
                .hover(|s| s.bg(c(color::HOVER)))
                .tooltip(crate::files_panel::tip(tip, &[]))
                .on_click(cx.listener(move |ws, _, _, cx| {
                    if !ws.update_window_early(cx) {
                        crate::offline::open_own(&url, cx)
                    }
                }))
                .child(tr!(ctx = "update window", "All changes"))
        });
        Some(
            div()
                // Only a place for the box: what lies beside it stays usable, so no scrim and nothing occluded.
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("upd-win")
                        .debug_selector(|| "upd-win".into())
                        .role(gpui::Role::Dialog)
                        .aria_label(title.clone())
                        .track_focus(&focus)
                        .occlude()
                        .w(px(520.0))
                        .max_w(gpui::relative(0.92))
                        // In a low window the changes scroll; the title and the buttons stay in sight.
                        .max_h(gpui::relative(0.84))
                        .p_4()
                        .bg(c(color::SURFACE))
                        .border_1()
                        .border_color(c(if security {
                            color::WARN
                        } else {
                            color::SEPARATOR_STRONG
                        }))
                        .rounded(px(size::R_XL))
                        .shadow(theme::elevation(3))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .when(security, |d| d.child(icon("lock", 14.0, color::WARN)))
                                .child(div().min_w_0().child(list_text(WINDOW, 0, title))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_col()
                                .gap_1()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(page_text(WINDOW, Self::released_line(f)))
                                // The advice below says these two by itself.
                                .when(
                                    !matches!(method, Method::Managed(_) | Method::Blocked(_)),
                                    |d| {
                                        d.child(page_text(
                                            WINDOW,
                                            update_view::method_line(&method),
                                        ))
                                    },
                                ),
                        )
                        .children(notes)
                        .children(all)
                        .children(advice)
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(skip)
                                .child(div().flex_1())
                                .child(later)
                                .children(update),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(all(test, feature = "update-checker"))]
#[path = "update_window_tests.rs"]
pub(super) mod tests;
