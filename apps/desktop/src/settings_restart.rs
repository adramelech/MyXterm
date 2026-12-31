//! A setting that applies at the next start (user remarks 2026-12-25; review TAB_LOOK_R1 §3, §6): what its row says,
//! the offer of a translation into the system's language, and "Restart now".
//!
//! - The state is stored against running ([`crate::lang::pending`]), never a click or a timer: it is still there when
//!   Settings is opened again, and gone when the running language is chosen again.
//! - The language never changes under an open window: a confirmation being read keeps its words (UI_I18N M12). The
//!   chosen language only says, in its own words, that it was taken.
//! - "Restart now" follows the update restart's rule: with anything live it asks, and Enter and Esc mean Later.

use super::toasts::{LangToast, ToastAction};
use super::*;
use crate::updates::SheetButton;
use myxterm_l10n::{Lang, tr};

/// `settings.toml` `after_restart`: how the start after "Restart now" begins. The tabs come back, not connected ...
const TABS: &str = "tabs"; // l10n: not-ui stored value
/// ... and Settings is in front, because it was.
const SETTINGS: &str = "settings"; // l10n: not-ui stored value

/// Row, toast and restart sheet say it with the same words.
pub(super) fn saved_note() -> &'static str {
    tr!("Saved. Applies the next time MyXterm starts.")
}

/// What a restart is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RestartFor {
    Setting,
    /// To the version that waits.
    Update,
    /// Back to the version before.
    Revert,
}

impl Workspace {
    /// The language the next start will have, when it is not the running one. A demo stores nothing.
    pub(super) fn pending_language(&self) -> Option<Lang> {
        if self.demo {
            return None;
        }
        crate::lang::pending(&self.ui_language)
    }

    /// Whether setting `id` waits for the next start.
    pub(super) fn waits_for_restart(&self, id: &str) -> bool {
        match id {
            "ui_language" => self.pending_language().is_some(),
            // As an administrator the system's bar stays at the next start, too: nothing waits.
            "own_title_bar" => {
                !self.demo
                    && !myxterm_elevation::app_elevated()
                    && self.own_title_bar != crate::platform::own_title_bar()
            }
            _ => false,
        }
    }

    /// Under the row of a setting that waits: saved and when, in the running language and in the chosen one, and
    /// "Restart now" (not for a row a policy locks).
    pub(super) fn restart_note(
        &self,
        id: &'static str,
        locked: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.waits_for_restart(id) {
            return None;
        }
        let next = (id == "ui_language")
            .then(|| self.pending_language())
            .flatten();
        let own = next.map_or_else(saved_note, |l| myxterm_l10n::with_lang(l, saved_note));
        let line = |which: &'static str, t: &'static str| {
            div()
                .debug_selector(move || format!("setting-saved-{which}-{id}"))
                .child(gpui::SharedString::new_static(t))
        };
        Some(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_4()
                .gap_y_2()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(px(260.0))
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(line("here", saved_note()))
                        .when(own != saved_note(), |d| d.child(line("own", own))),
                )
                .when(!locked, |d| {
                    d.child(
                        Self::button_kind(
                            "setting-restart",
                            "",
                            tr!(ctx = "toast action", "Restart now"),
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "setting-restart".into())
                        .on_click(cx.listener(|ws, _, window, cx| ws.settings_restart(window, cx))),
                    )
                })
                .into_any_element(),
        )
    }

    /// The language row was used: saved at once; what a toast said about the language is over.
    pub(super) fn choose_language(&mut self, code: &str, cx: &mut Context<Self>) {
        self.ui_language = code.to_string();
        if self.toasts.iter().any(|t| t.language.is_some()) {
            self.toasts.retain(|t| t.language.is_none());
            self.language_note_shown = true;
        }
        self.save_settings();
        cx.notify();
    }

    /// Once per install: the system's language is one MyXterm has a draft of. A toast that stays, in that language; it
    /// takes no focus and no terminal gets another size. Only an answer ends it: unanswered, it is back at the next start.
    pub(super) fn offer_language(&mut self, cx: &mut Context<Self>) {
        if settings_page::Policy::current()
            .lock_of("ui_language")
            .is_some()
        {
            return;
        }
        let os = crate::lang::system_languages();
        let info = myxterm_l10n::catalog;
        let shown = self.language_note_shown || !self.ui_language.is_empty();
        if let Some(l) = crate::lang::draft_offer(os, myxterm_l10n::current(), info, shown) {
            self.push_language_toast(LangToast::Offer(l), cx);
        }
    }

    /// "Switch to …" on the offer: saved, and the toast says so in the same place.
    pub(super) fn take_language(&mut self, l: Lang, cx: &mut Context<Self>) {
        self.choose_language(l.code(), cx);
        if self.pending_language().is_some() {
            self.push_language_toast(LangToast::Saved(l), cx);
        }
    }

    /// "Restart now": at once with nothing to lose, otherwise the sheet that names what ends.
    pub(super) fn settings_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let live: usize = (0..self.tabs.len()).map(|i| self.live_panes(i, cx).0).sum();
        let work = self.quit_work(cx);
        if !crate::updates::restart_asks(live, self.editor.is_some(), &work)
            && self.restart_version_note().is_none()
        {
            self.restart_now(RestartFor::Setting, window, cx);
            return;
        }
        self.menu = None;
        self.upd_sheet = Some(update_view::UpdateSheet {
            mode: update_view::SheetMode::Settings,
            focus: SheetButton::Cancel,
        });
        // The main window draws the sheet and takes the keyboard for it.
        self.upd_sheet_focus = true;
        if window.window_handle() != self.main {
            let main = self.main;
            cx.defer(move |cx| {
                let _ = main.update(cx, |_, window, _| window.activate_window());
            });
        }
        cx.notify();
    }

    /// Every restart that was agreed to goes through here: text of an editor tab that isn't saved is asked about first.
    pub(super) fn restart_now(
        &mut self,
        what: RestartFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.texts_guard(&edit_guard::GuardThen::Restart(what), window, cx) {
            return;
        }
        match what {
            RestartFor::Setting => self.settings_restart_now(cx),
            RestartFor::Update | RestartFor::Revert => {
                self.upd.restart_after = true;
                self.upd.revert_on_quit |= what == RestartFor::Revert;
                quit_app(cx);
            }
        }
    }

    /// The end of this run; [`Self::shutdown`] starts the next one.
    pub(super) fn settings_restart_now(&mut self, cx: &mut Context<Self>) {
        let front = self.tabs.get(self.active_of(MAIN_STRIP));
        self.after_restart = if matches!(front, Some(Tab::Settings)) {
            SETTINGS
        } else {
            TABS
        };
        self.upd.restart_after = true;
        self.end_for_restart(cx);
    }

    /// The guard let the app end; for good, or for a restart that was asked for (a waiting backup).
    pub(super) fn leave(&mut self, cx: &mut Context<Self>) {
        self.backups.restart.go();
        if self.backups.restart.going() {
            self.end_for_restart(cx);
        } else {
            quit_app(cx);
        }
    }

    /// Ends this run for the next one, which [`Self::shutdown`] starts. The App Store edition can't be sure that macOS lets
    /// it start a copy of itself: there the copy has to be up first, and without it MyXterm stays open (review MAS code
    /// R1, H7).
    fn end_for_restart(&mut self, cx: &mut Context<Self>) {
        if !crate::edition::STORE {
            quit_app(cx);
            return;
        }
        if self.next_copy.is_some() {
            return;
        }
        self.next_copy = Some(cx.spawn(async move |this, cx| {
            let up = cx
                .background_spawn(async { crate::updates::start_next_copy() })
                .await;
            let _ = this.update(cx, |ws, cx| match up {
                Ok(()) => {
                    ws.next_copy_runs = true;
                    quit_app(cx);
                }
                Err(why) => ws.restart_failed(&why, cx),
            });
        }));
    }

    fn restart_failed(&mut self, why: &str, cx: &mut Context<Self>) {
        eprintln!("myxterm: the restart didn't start a new MyXterm: {why}"); // l10n: not-ui stderr log
        self.next_copy = None;
        self.after_restart = "";
        self.upd.restart_after = false;
        self.backups.restart = backup_page::Restart::No;
        let text = tr!(
            "MyXterm couldn't restart by itself, so it is still open. Quit MyXterm and open it again."
        );
        self.push_lasting_toast_with(text.to_owned(), Some(ToastAction::Quit), cx);
    }

    /// The version this restart also installs (or goes back to), said before it happens.
    pub(super) fn restart_version_note(&self) -> Option<String> {
        if self.upd.revert_on_quit && !self.upd.elevated {
            return Some(
                tr!(
                    safety,
                    "This restart also goes back to the previous version of MyXterm."
                )
                .to_string(),
            );
        }
        let (v, installer) = self.upd.waiting()?;
        Some(if installer {
            tr!(
                safety,
                "This restart also installs MyXterm {v}. Windows Installer does it; start MyXterm again when it is done.",
                v = v
            )
        } else {
            tr!(safety, "This restart also installs MyXterm {v}.", v = v)
        })
    }

    /// The first thing after such a restart: the tabs of the last run, none of them connected whatever the settings say,
    /// and Settings where it was. False: an ordinary start.
    pub(super) fn after_settings_restart(
        &mut self,
        how: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if how.is_empty() {
            return false;
        }
        // Told once: a crash right after this must not repeat it.
        self.save_settings();
        self.restore_cold(window, cx);
        if how == SETTINGS
            && let Some(d) = settings_page::SETTINGS
                .iter()
                .find(|d| d.id == "ui_language")
        {
            self.open_settings_at(d, window, cx);
        }
        true
    }
}

/// The buttons of the language toast, in the language it speaks.
pub(super) fn language_actions(t: LangToast) -> Vec<ToastAction> {
    match t {
        LangToast::Offer(l) => vec![ToastAction::LanguageNotNow, ToastAction::SwitchLanguage(l)],
        LangToast::Saved(_) => vec![ToastAction::LanguageLater, ToastAction::RestartNow],
    }
}

/// Its text.
pub(super) fn language_text(t: LangToast) -> String {
    match t {
        LangToast::Offer(_) => tr!(
            note = "Shown in the language it offers, on a computer that uses this language. \"This language\" is the language of your translation.",
            "MyXterm also speaks this language. The translation is a draft that no native speaker has reviewed yet."
        )
        .to_string(),
        LangToast::Saved(_) => saved_note().to_string(),
    }
}

#[cfg(test)]
#[path = "settings_restart_tests.rs"]
mod tests;
