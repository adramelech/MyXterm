//! "About this edition" (MAS-001): the one window of the App Store edition that says what isn't in it. At the first
//! start, once, after the window has been drawn and only when nothing is open; later from Help and wherever something
//! that isn't here was asked for. Esc and Enter close it, the keyboard goes back to where it was.

use super::notices::{Closed, sheet_frame};
use super::*;
use crate::edition;
use myxterm_l10n::tr;

pub(crate) struct EditionSheet {
    /// What was asked for and isn't here, first.
    reason: Option<String>,
    focus: FocusHandle,
}

impl gpui::EventEmitter<Closed> for EditionSheet {}

impl EditionSheet {
    fn compare(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = edition::COMPARE {
            crate::offline::open_own(url, cx);
        }
        cx.emit(Closed);
    }
}

impl Render for EditionSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sheet_frame("edition-sheet", edition::title(), &self.focus, 480.0)
            .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                match k.key.as_str() {
                    "escape" => cx.emit(Closed),
                    // On a button Enter is the button's own; anywhere else it is "Continue".
                    "enter"
                        if v.focus.is_focused(window) && !ev.is_held && !k.modifiers.modified() =>
                    {
                        cx.emit(Closed)
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .children(self.reason.clone().map(|r| {
                div()
                    .debug_selector(|| "edition-reason".into())
                    .text_color(c(color::TEXT))
                    .child(r)
            }))
            .child(
                div()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(edition::about()),
            )
            .footer(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when(edition::COMPARE.is_some(), |d| {
                        d.child(
                            Workspace::button("edition-compare", "", edition::compare(), false)
                                .debug_selector(|| "edition-compare".into())
                                .on_click(cx.listener(|v, _, _, cx| v.compare(cx))),
                        )
                    })
                    .child(
                        Workspace::button(
                            "edition-continue",
                            "",
                            tr!(button, ctx = "edition sheet", "Continue"),
                            true,
                        )
                        .debug_selector(|| "edition-continue".into())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ),
            )
            .finish()
    }
}

impl Workspace {
    /// Help > About this edition, or `reason`: what was asked for and isn't here.
    pub(crate) fn open_edition(
        &mut self,
        reason: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        let sheet = cx.new(|_| EditionSheet {
            reason,
            focus: focus.clone(),
        });
        self.open_sheet(sheet, &focus, window, cx);
    }

    /// For somebody who used MyXterm of our website: the keys of SSH servers they agreed to there, from a file they pick.
    pub(super) fn bring_known_hosts(&mut self, cx: &mut Context<Self>) {
        let Some(mine) = myxterm_paths::layout()
            .known_hosts()
            .map(std::path::PathBuf::from)
        else {
            return;
        };
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!(ctx = "file dialog", "Use this file").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(other) = paths.into_iter().next() else {
                return;
            };
            let done = cx
                .background_spawn(async move {
                    if let Some(dir) = mine.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    myxterm_ssh::KnownHosts::bring_over(&mine, &other)
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.push_lasting_toast(edition::brought_over(done.map_err(|e| e.to_string())), cx)
            });
        })
        .detach();
    }

    /// At start: the window once in the life of this profile, after the first frame.
    pub(super) fn offer_edition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |ws, window, cx| {
            ws.edition_first_frame(edition::STORE, window, cx)
        });
    }

    /// Something already open (a session named on the command line, another dialog) goes first; the next start tries
    /// again then.
    fn edition_first_frame(&mut self, store: bool, window: &mut Window, cx: &mut Context<Self>) {
        let busy = self.sheet.is_some()
            || self.editor.is_some()
            || self.palette.is_some()
            || (self.tabs.iter()).any(|t| !matches!(t, Tab::Home));
        if !store || self.edition_note_shown || busy {
            return;
        }
        self.edition_note_shown = true;
        self.save_settings();
        self.open_edition(None, window, cx);
    }
}

#[cfg(test)]
#[path = "edition_sheet_tests.rs"]
mod tests;
