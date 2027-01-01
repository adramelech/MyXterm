//! Toasts (APP-005, DES-007 §5.10): short confirmations ("Saved…", "Moved to…", "Opened … in Windows App") appear
//! bottom-right above the status bar and go away by themselves; warnings and errors stay banners until dismissed.
//! At most three; each has one one-shot timer (nothing polls, idle stays at 0 %). A toast may carry one action
//! ("Undo", SESSION_TREE_R1 §1.6): it stays 8 s, waits while the pointer is on it, and never takes keyboard focus.
//!
//! The "update available" toast (owner report; Fable review M1/F1/F2) is different: its action is "Details" only, it
//! is never pushed out by other toasts, and its 15 s count only while the window is active and the pointer is not on
//! it. Only then, or a click on Details or its close button, does the user count as told; otherwise a later check
//! shows it again (at most three times per version). A security release stays until closed.
//!
//! The "update checks are on" disclosure (owner decision 2026-12-12) is a toast too, so it never covers a pane's
//! identity strip or resizes a terminal: Turn off, OK and Details, no timer, never pushed out, gone only when the user
//! answers it (its close button counts as OK) or decides about checks elsewhere.

use super::*;
use std::time::{Duration, Instant};

/// How long a toast stays.
const TOAST_TTL: Duration = Duration::from_secs(4);
/// How long a toast with an action stays (R1 §1.6).
const ACTION_TTL: Duration = Duration::from_secs(8);
/// How long the "update available" toast stays on screen in an active window before it counts as seen.
pub(crate) const UPDATE_TTL: Duration = Duration::from_secs(15);
/// While the pointer rests on a toast or its text is selected, its timer re-checks after this long.
const HOVER_RECHECK: Duration = Duration::from_secs(2);
pub(super) const TOAST_MAX: usize = 3;
/// A toast's width.
const TOAST_W: f32 = 320.0;

/// The name of a toast's text for selecting it.
fn toast_region(id: u64) -> String {
    format!("toast-{id}")
}

pub(crate) struct Toast {
    pub id: u64,
    pub text: String,
    /// Something was done (a tick), and not only said.
    pub done: bool,
    /// What the toast offers: none, one, or the disclosure's three.
    pub actions: Vec<ToastAction>,
    /// Set for the "update available" toast.
    pub update: Option<UpdateToastClock>,
    /// The "update checks are on" disclosure.
    pub disclosure: bool,
    /// The offer of a translation, or what became of it (settings_restart.rs).
    pub language: Option<LangToast>,
    /// No timer: it stays until closed, and isn't pushed out.
    pub lasting: bool,
    /// Its time is over, but nobody was at the window: it starts again when the window is used.
    pub unseen: bool,
}

/// The language toast: written in the language it is about, whatever the window speaks. No timer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LangToast {
    /// The system's language is one MyXterm has a draft of.
    Offer(myxterm_l10n::Lang),
    /// It was taken; it applies at the next start.
    Saved(myxterm_l10n::Lang),
}

impl LangToast {
    fn lang(self) -> myxterm_l10n::Lang {
        match self {
            LangToast::Offer(l) | LangToast::Saved(l) => l,
        }
    }
}

/// An action a toast can offer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ToastAction {
    /// Undo the tree operation with this sequence number (only while it is still the latest one).
    Undo(u64),
    /// The sessions that this tree operation brought into a folder with a sign-in: their list (SESS-002).
    UseFolders(u64),
    /// Open (or switch to) the Updates tab.
    UpdateDetails,
    /// The disclosure's "Turn off": update checks off.
    UpdatesOff,
    /// The disclosure's "OK": it doesn't come back.
    UpdatesOk,
    /// Go to the tab with this key (discussion #464: tabs added from the command line).
    ShowTab(u64),
    /// The card of a link that waits (SESS-004).
    ShowLink,
    /// The language offer: save this language.
    SwitchLanguage(myxterm_l10n::Lang),
    LanguageNotNow,
    /// A saved language: go on working.
    LanguageLater,
    /// A saved language: the restart, through its sheet when something is live.
    RestartNow,
    /// Quit, through its guard (the App Store edition: a folder macOS leaves open until then).
    #[cfg_attr(not(feature = "mac-app-store"), allow(dead_code))]
    Quit,
}

impl ToastAction {
    pub(crate) fn label(self) -> gpui::SharedString {
        // The language toast's words are not on a safety surface: a draft is what it offers.
        gpui::SharedString::new_static(match self {
            ToastAction::SwitchLanguage(l) => {
                return tr!(
                    ctx = "toast action",
                    note = "{language} is the language's own name, in the nominative (Deutsch, Русский, Українська).",
                    "Switch to {language}",
                    language = l.autonym()
                )
                .into();
            }
            ToastAction::LanguageNotNow => tr!(ctx = "toast action", "Not now"),
            ToastAction::LanguageLater => tr!(ctx = "toast action", "Later"),
            ToastAction::RestartNow => tr!(ctx = "toast action", "Restart now"),
            ToastAction::Quit => tr!(ctx = "toast action", "Quit MyXterm"),
            ToastAction::Undo(_) => tr!(ctx = "toast action", "Undo"),
            ToastAction::UseFolders(_) => tr!(ctx = "toast action", "Use the login\u{2026}"),
            ToastAction::UpdateDetails => tr!(ctx = "toast action", "Details"),
            ToastAction::UpdatesOff => tr!(ctx = "toast action", "Turn off"),
            ToastAction::UpdatesOk => tr!(ctx = "toast action", "OK"),
            ToastAction::ShowTab(_) | ToastAction::ShowLink => tr!(ctx = "toast action", "Show"),
        })
    }

    /// A distinct element id per action within one toast.
    fn slot(self) -> usize {
        match self {
            ToastAction::Undo(_) => 0,
            ToastAction::UpdateDetails => 1,
            ToastAction::UpdatesOff => 2,
            ToastAction::UpdatesOk => 3,
            ToastAction::ShowTab(_) => 4,
            ToastAction::SwitchLanguage(_) => 5,
            ToastAction::LanguageNotNow => 6,
            ToastAction::LanguageLater => 7,
            ToastAction::RestartNow => 8,
            ToastAction::Quit => 9,
            ToastAction::UseFolders(_) => 10,
            ToastAction::ShowLink => 11,
        }
    }
}

/// The update toast's state: which version it announces, whether it stays until closed, and how long it has been on
/// screen in an active window without the pointer on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdateToastClock {
    pub version: String,
    pub sticky: bool,
    pub exposure: Exposure,
}

/// Time on screen that counts (window active, not hovered): accumulated across pauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Exposure {
    shown: Duration,
    since: Option<Instant>,
}

impl Exposure {
    /// Counting from `now` (if not already); returns how much of [`UPDATE_TTL`] is left.
    pub(crate) fn run(&mut self, now: Instant) -> Duration {
        if self.since.is_none() {
            self.since = Some(now);
        }
        UPDATE_TTL.saturating_sub(self.total(now))
    }

    /// Stops counting (window inactive or minimised, or the pointer on the toast).
    pub(crate) fn pause(&mut self, now: Instant) {
        if let Some(s) = self.since.take() {
            self.shown += now.saturating_duration_since(s);
        }
    }

    pub(crate) fn total(&self, now: Instant) -> Duration {
        self.shown
            + self
                .since
                .map_or(Duration::ZERO, |s| now.saturating_duration_since(s))
    }
}

/// Which toast goes when there are more than [`TOAST_MAX`]: the oldest one that is not kept (the update toast and the
/// disclosure; Fable M1: three quick "Saved…" confirmations must not push the update announcement out).
fn evict_index(kept: &[bool]) -> Option<usize> {
    kept.iter().position(|k| !k)
}

/// How serious a one-line workspace note is. Chosen where the note is raised, never from its wording: the text is
/// translated, so a word list would classify the same note differently per language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Severity {
    /// A confirmation or progress note: becomes a toast.
    Info,
    /// A problem or refusal: stays a banner until dismissed.
    Warning,
}

/// Puts `text` where its severity says: warnings in the banner, the rest in the toast slot.
pub(crate) fn place(
    severity: Severity,
    text: String,
    banner: &mut Option<String>,
    info: &mut Option<String>,
) {
    match severity {
        Severity::Warning => *banner = Some(text),
        Severity::Info => *info = Some(text),
    }
}

impl Workspace {
    pub(crate) fn push_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.push_toast_with(text, None, cx);
    }

    /// Says something, for example why nothing happened: no tick.
    pub(crate) fn push_hint(&mut self, text: String, cx: &mut Context<Self>) {
        let id = self.push_toast_with(text, None, cx);
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
            t.done = false;
        }
    }

    pub(crate) fn push_toast_with(
        &mut self,
        text: String,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.keep_note(&text, Severity::Info, cx);
        self.toast_seq += 1;
        let id = self.toast_seq;
        self.toasts.push(Toast {
            id,
            text,
            done: true,
            actions: action.into_iter().collect(),
            update: None,
            disclosure: false,
            language: None,
            lasting: false,
            unseen: false,
        });
        self.trim_toasts();
        let ttl = if action.is_some() {
            ACTION_TTL
        } else {
            TOAST_TTL
        };
        Self::expire_toast(id, ttl, cx);
        cx.notify();
        id
    }

    /// The text of the toast [`Self::push_lasting_toast`] left on screen.
    pub(crate) fn lasting_toast(&self) -> Option<&str> {
        self.toasts
            .iter()
            .find(|t| t.lasting)
            .map(|t| t.text.as_str())
    }

    /// A problem nobody at this window caused: it stays until closed, like a banner, but moves nothing. One at a time.
    pub(crate) fn push_lasting_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.push_lasting_toast_with(text, None, cx);
    }

    pub(crate) fn push_lasting_toast_with(
        &mut self,
        text: String,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        self.keep_note(&text, Severity::Warning, cx);
        self.toasts.retain(|t| !t.lasting);
        self.toast_seq += 1;
        self.toasts.push(Toast {
            id: self.toast_seq,
            text,
            done: false,
            actions: action.into_iter().collect(),
            update: None,
            disclosure: false,
            language: None,
            lasting: true,
            unseen: false,
        });
        self.trim_toasts();
        cx.notify();
    }

    /// The "update available" toast (one at a time: a newer one replaces it). Its timer runs only while the window
    /// is active and the pointer is not on it; a security release has none.
    #[cfg_attr(not(feature = "update-checker"), allow(dead_code))]
    pub(crate) fn push_update_toast(
        &mut self,
        t: crate::updates::UpdateToast,
        cx: &mut Context<Self>,
    ) {
        self.keep_note(&t.text, Severity::Info, cx);
        self.toasts.retain(|t| t.update.is_none());
        self.toast_seq += 1;
        let id = self.toast_seq;
        self.toasts.push(Toast {
            id,
            text: t.text,
            done: false,
            actions: vec![ToastAction::UpdateDetails],
            update: Some(UpdateToastClock {
                version: t.version,
                sticky: t.sticky,
                exposure: Exposure::default(),
            }),
            disclosure: false,
            language: None,
            lasting: false,
            unseen: false,
        });
        self.trim_toasts();
        self.update_toast_clock(cx);
        cx.notify();
    }

    /// The "update checks are on" disclosure: stays until answered (no timer), takes no focus, opens nothing.
    pub(crate) fn push_disclosure_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.toasts.retain(|t| !t.disclosure);
        self.toast_seq += 1;
        self.toasts.push(Toast {
            id: self.toast_seq,
            text,
            done: false,
            actions: vec![
                ToastAction::UpdatesOff,
                ToastAction::UpdatesOk,
                ToastAction::UpdateDetails,
            ],
            update: None,
            disclosure: true,
            language: None,
            lasting: false,
            unseen: false,
        });
        self.trim_toasts();
        cx.notify();
    }

    /// The language toast: one at a time, it stays until answered, takes no focus.
    pub(super) fn push_language_toast(&mut self, t: LangToast, cx: &mut Context<Self>) {
        self.toasts.retain(|t| t.language.is_none());
        self.toast_seq += 1;
        self.toasts.push(Toast {
            id: self.toast_seq,
            text: myxterm_l10n::with_lang(t.lang(), || settings_restart::language_text(t)),
            done: !matches!(t, LangToast::Offer(_)),
            actions: settings_restart::language_actions(t),
            update: None,
            disclosure: false,
            language: Some(t),
            lasting: false,
            unseen: false,
        });
        self.trim_toasts();
        cx.notify();
    }

    fn trim_toasts(&mut self) {
        while self.toasts.len() > TOAST_MAX {
            let kept: Vec<bool> = self
                .toasts
                .iter()
                .map(|t| t.update.is_some() || t.disclosure || t.lasting || t.language.is_some())
                .collect();
            match evict_index(&kept) {
                Some(i) => {
                    self.toasts.remove(i);
                }
                None => break,
            }
        }
    }

    /// Starts or pauses the update toast's clock after anything that changes whether it counts (pushed, window
    /// activated or deactivated, pointer on or off it), and removes it as seen once its full time has counted. One
    /// one-shot timer at a time; nothing runs while it is paused.
    pub(crate) fn update_toast_clock(&mut self, cx: &mut Context<Self>) {
        // A stack held back over an agent card (MCP-001) is not on screen: its time doesn't count either.
        #[cfg(feature = "agents")]
        let active = self.win_active && !self.agents.toasts_held;
        #[cfg(not(feature = "agents"))]
        let active = self.win_active;
        let hover = self.toast_hover;
        let read = |id: u64| crate::select_text::in_use(&toast_region(id), cx);
        let now = Instant::now();
        let Some(t) = self.toasts.iter_mut().find(|t| t.update.is_some()) else {
            self.update_toast_timer = None;
            return;
        };
        let id = t.id;
        let Some(u) = t.update.as_mut() else { return };
        if u.sticky || !active || hover == Some(id) || read(id) {
            u.exposure.pause(now);
            // Nothing tells when its text isn't selected any more: look again.
            let again = active && !u.sticky && hover != Some(id);
            self.update_toast_timer = again.then(|| {
                cx.spawn(async move |ws, cx| {
                    cx.background_executor().timer(HOVER_RECHECK).await;
                    let _ = ws.update(cx, |ws, cx| ws.update_toast_clock(cx));
                })
            });
            return;
        }
        let left = u.exposure.run(now);
        if left.is_zero() {
            // Seen for its full time in an active window: the user was told.
            let version = u.version.clone();
            self.toasts.retain(|t| t.id != id);
            self.update_toast_timer = None;
            self.upd.toast_told(&version);
            cx.notify();
            return;
        }
        self.update_toast_timer = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(left).await;
            let _ = ws.update(cx, |ws, cx| ws.update_toast_clock(cx));
        }));
    }

    /// The window became active or inactive (minimised included).
    pub(crate) fn toast_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.win_active = active;
        if active {
            let ids: Vec<u64> = (self.toasts.iter_mut())
                .filter_map(|t| std::mem::take(&mut t.unseen).then_some(t.id))
                .collect();
            for id in ids {
                Self::expire_toast(id, ACTION_TTL, cx);
            }
        }
        self.update_toast_clock(cx);
    }

    /// One one-shot timer per toast; a hovered toast re-arms it instead of disappearing under the pointer.
    fn expire_toast(id: u64, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(after).await;
            let _ = ws.update(cx, |ws, cx| {
                if ws.toast_hover == Some(id) || crate::select_text::in_use(&toast_region(id), cx) {
                    Self::expire_toast(id, HOVER_RECHECK, cx);
                    return;
                }
                // MCP-001 (3c recheck): a toast held back over an agent card has not been seen; it waits.
                #[cfg(feature = "agents")]
                if ws.agents.toasts_held {
                    Self::expire_toast(id, HOVER_RECHECK, cx);
                    return;
                }
                // Tabs from the command line: whoever typed it is at another window, and comes here next.
                if !ws.win_active
                    && let Some(t) = ws.toasts.iter_mut().find(|t| t.id == id)
                    && matches!(
                        t.actions[..],
                        [ToastAction::ShowTab(_) | ToastAction::ShowLink]
                    )
                {
                    t.unseen = true;
                    return;
                }
                ws.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
    }

    /// Closes a toast by the user's hand (its action or its close button): for the update toast, the user was told;
    /// the disclosure was seen (OK).
    fn close_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.toasts.iter().find(|t| t.id == id) {
            if let Some(u) = &t.update {
                let version = u.version.clone();
                self.upd.toast_told(&version);
            }
            if t.disclosure {
                self.upd.acknowledge();
            }
            // Closing the offer is "Not now": an answer.
            if matches!(t.language, Some(LangToast::Offer(_))) {
                self.language_note_shown = true;
                self.save_settings();
            }
        }
        self.toasts.retain(|t| t.id != id);
        if self.toast_hover == Some(id) {
            self.toast_hover = None;
        }
        self.update_toast_clock(cx);
    }

    pub(crate) fn run_toast_action(
        &mut self,
        id: u64,
        action: ToastAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_toast(id, cx);
        match action {
            ToastAction::Undo(seq) => self.tree_undo(Some(seq), cx),
            ToastAction::UseFolders(seq) => {
                if self.tree.moved_in.0 == seq {
                    let ids = std::mem::take(&mut self.tree.moved_in.1);
                    self.open_these_sheet(ids, window, cx);
                }
            }
            // Only on this click: the toast itself never opens a tab or moves focus.
            ToastAction::UpdateDetails => self.open_updates(window, cx),
            ToastAction::UpdatesOff => self.updates_turn_off(cx),
            ToastAction::UpdatesOk | ToastAction::LanguageNotNow | ToastAction::LanguageLater => {}
            ToastAction::SwitchLanguage(l) => self.take_language(l, cx),
            ToastAction::RestartNow => self.settings_restart(window, cx),
            ToastAction::Quit => {
                if self.request_quit(window, cx) {
                    self.leave(cx);
                }
            }
            ToastAction::ShowLink => self.in_main(cx, |ws, window, cx| ws.show_link(window, cx)),
            ToastAction::ShowTab(key) => {
                if let Some(i) = self.tab_index(key) {
                    self.activate(i, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// How far the main window's toasts stay from its right edge: beside a sidebar on the right, not over the rows
    /// that were just moved (review SIDEBAR_448 S6), as long as the window is wide enough for both.
    pub(crate) fn toast_room(&self, window: &gpui::Window) -> f32 {
        if !self.sidebar_right {
            return 0.0;
        }
        let free = f32::from(window.viewport_size().width) - TOAST_W - 2.0 * 16.0;
        self.sidebar_space(window).min(free).max(0.0)
    }

    /// The toast stack of one window. `main`: the main window's stack ([`Self::toast_room`] from the right edge), the
    /// only one measured for the agent card (the cards live in the main window); a detached window's stack, at
    /// another size, never writes the shared bounds.
    pub(crate) fn toast_stack(
        &self,
        main: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let room = main.unwrap_or(0.0);
        #[cfg(feature = "agents")]
        let main = main.is_some();
        if self.toasts.is_empty() {
            return None;
        }
        // MCP-001 review M2: a toast is never drawn over an agent's approval card. With one on screen the stack sits
        // at the top right, over the tab's log, and its bounds count as a cover if it still reaches the card.
        #[cfg(feature = "agents")]
        let top = match self
            .agents
            .toast_place
            .unwrap_or_else(|| self.agent_toast_place(cx))
        {
            agents_ws::ToastPlace::Normal => None,
            agents_ws::ToastPlace::Top(t) => Some(t),
            agents_ws::ToastPlace::Held => return None,
        };
        #[cfg(not(feature = "agents"))]
        let top: Option<gpui::Pixels> = None;
        let mut stack = div()
            .absolute()
            .debug_selector(|| "toasts".into())
            .right(px(16.0 + room))
            .when_some(top, |d, t| d.top(t))
            .when(top.is_none(), |d| {
                d.bottom(px(size::STATUS_BAR + 12.0 + self.snippet_bar.height()))
            })
            .flex()
            .flex_col()
            .gap_2()
            .items_end();
        for t in &self.toasts {
            let id = t.id;
            let update = t.update.as_ref();
            let lang = t.language.map(LangToast::lang);
            // An action is a plain click target, not a tab stop: a toast never takes focus (the close button is the
            // keyboard way out; on the disclosure it counts as OK).
            let action_button = |action: ToastAction, cx: &mut Context<Self>| {
                let label = match lang {
                    Some(l) => myxterm_l10n::with_lang(l, || action.label()),
                    None => action.label(),
                };
                let name = label.clone();
                div()
                    .id(("toast-action", id as usize * 9 + action.slot()))
                    .debug_selector(move || format!("toast-action-{name}"))
                    .h(px(22.0))
                    .px_2()
                    .flex()
                    .flex_none()
                    .items_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(color::ACCENT))
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.run_toast_action(id, action, window, cx)
                    }))
                    .child(label)
            };
            let close = focusable_flat(div().id(("toast-close", id as usize)))
                .size(px(20.0))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |ws, _, _, cx| {
                    ws.close_toast(id, cx);
                    cx.notify();
                }))
                .child(icon("close", 12.0, color::TEXT_TERTIARY));
            let glyph = match update {
                Some(u) if u.sticky => icon("lock", 14.0, color::WARN),
                Some(_) => icon("arrow-down", 14.0, color::ACCENT),
                None if t.lasting => icon("warning", 14.0, color::WARN),
                None if t.done => icon("status-ok", 14.0, color::OK),
                None => icon("info", 14.0, color::ACCENT),
            };
            let text = crate::select_text::select_text(toast_region(id), 0, t.text.clone());
            let text = div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "toast-text".into())
                .child(text);
            // One action sits on the text's line; several get a row of their own under it.
            let body = if t.actions.len() > 1 {
                let mut row = div().flex().justify_end().gap_1();
                for &action in &t.actions {
                    row = row.child(action_button(action, cx));
                }
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(glyph)
                            .child(text)
                            .child(close),
                    )
                    .child(row)
            } else {
                let mut line = div().flex().items_center().gap_2().child(glyph).child(text);
                for &action in &t.actions {
                    line = line.child(action_button(action, cx));
                }
                line.child(close)
            };
            stack = stack.child(
                div()
                    .id(("toast", id as usize))
                    .when(t.disclosure, |d| {
                        d.debug_selector(|| "upd-disclosure".into())
                    })
                    .when(t.language.is_some(), |d| {
                        d.debug_selector(|| "language-toast".into())
                    })
                    .w(px(TOAST_W))
                    .px_3()
                    .py(px(10.0))
                    .rounded(px(size::R_LG))
                    .bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(if update.is_some_and(|u| u.sticky) {
                        color::WARN
                    } else {
                        color::BORDER
                    }))
                    .shadow(theme::elevation(2))
                    .occlude()
                    .on_hover(cx.listener(move |ws, hovered: &bool, _, cx| {
                        if *hovered {
                            ws.toast_hover = Some(id);
                        } else if ws.toast_hover == Some(id) {
                            ws.toast_hover = None;
                        }
                        ws.update_toast_clock(cx);
                    }))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT))
                    .child(body),
            );
        }
        // Measured in the main window only: two windows of different sizes writing one cell would each find the
        // other's bounds there and ask for another frame, for ever (an endless redraw while a toast shows).
        #[cfg(feature = "agents")]
        let stack = if !main {
            stack
        } else {
            let cell = self.agents.toast_bounds.clone();
            let height = self.agents.toast_height.clone();
            stack.child(
                gpui::canvas(
                    move |b, window, cx| {
                        height.set(Some(b.size.height));
                        // A new place asks for one more frame, so the agent card is judged against it (review M7).
                        if cell.replace(Some(b)) != Some(b) {
                            let handle = window.window_handle();
                            cx.defer(move |cx| {
                                let _ = handle.update(cx, |_, window, _| window.refresh());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
        };
        Some(stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_update_toast_counts_only_active_unhovered_time() {
        let t0 = Instant::now();
        let mut e = Exposure::default();
        assert_eq!(e.run(t0), UPDATE_TTL, "a fresh toast has its full time");
        // 5 s on screen, then the window goes inactive for an hour: the hour doesn't count.
        e.pause(t0 + Duration::from_secs(5));
        assert_eq!(
            e.total(t0 + Duration::from_secs(3600)),
            Duration::from_secs(5)
        );
        // Active again: 10 s left, counted from the activation.
        let back = t0 + Duration::from_secs(3600);
        assert_eq!(e.run(back), Duration::from_secs(10));
        // Running twice (re-armed by another event) doesn't restart or double-count.
        assert_eq!(e.run(back + Duration::from_secs(4)), Duration::from_secs(6));
        // Pointer on it for a minute: paused.
        e.pause(back + Duration::from_secs(4));
        e.pause(back + Duration::from_secs(64));
        assert_eq!(
            e.total(back + Duration::from_secs(64)),
            Duration::from_secs(9)
        );
        let again = back + Duration::from_secs(64);
        assert_eq!(e.run(again), Duration::from_secs(6));
        assert_eq!(
            e.run(again + Duration::from_secs(6)),
            Duration::ZERO,
            "seen in full"
        );
    }

    #[test]
    fn other_toasts_never_push_the_update_toast_out() {
        // [update, saved, saved, saved]: the oldest confirmation goes, not the older update toast.
        assert_eq!(evict_index(&[true, false, false, false]), Some(1));
        assert_eq!(evict_index(&[false, true, false, false]), Some(0));
        assert_eq!(evict_index(&[true]), None);
        assert_eq!(ToastAction::UpdateDetails.label(), "Details");
        // [disclosure, update, saved, saved]: both kept, the oldest confirmation goes.
        assert_eq!(evict_index(&[true, true, false, false]), Some(2));
        assert_eq!(ToastAction::UpdatesOff.label(), "Turn off");
        assert_eq!(ToastAction::UpdatesOk.label(), "OK");
    }

    #[test]
    fn severity_not_wording_decides_banner_or_toast() {
        let (mut banner, mut info) = (None, None);
        // Russian text that no English word list would flag.
        place(
            Severity::Warning,
            "Не удалось открыть сеанс".into(),
            &mut banner,
            &mut info,
        );
        assert_eq!(banner.as_deref(), Some("Не удалось открыть сеанс"));
        assert_eq!(info, None);
        // English text full of "warning" words, raised as a confirmation, stays a toast.
        place(
            Severity::Info,
            "Couldn't is only a word here".into(),
            &mut banner,
            &mut info,
        );
        assert_eq!(info.as_deref(), Some("Couldn't is only a word here"));
        assert_eq!(banner.as_deref(), Some("Не удалось открыть сеанс"));
    }
}
