//! The question about the folder's login (SESS-002) on the sign-in card of a remote desktop: "Use it" or "Never for this
//! session". "Not now" needs no button here, the card's own fields are below it. The workspace saves the answer; the card
//! takes the login only when the saved sessions say that it may be used.

use super::*;
use crate::workspace::folder_login::{Logins, kept_in_a_manager, question, unused_text};
use myxterm_sessions::Offer;
use std::time::Instant;

pub(super) struct FromFolder {
    /// Exactly what is shown: the answer counts for nothing else.
    asks: Option<(Offer, myxterm_l10n::Modal<Vec<String>>)>,
    /// Why the folder's login isn't used, when there is nothing to answer.
    says: Option<String>,
    error: Option<String>,
    shown: Instant,
    pub(super) use_it: FocusHandle,
    pub(super) never: FocusHandle,
}

impl FromFolder {
    pub(super) fn new(entry: &Entry, signs: &myxterm_sessions::Resolved, cx: &App) -> FromFolder {
        let mut f = FromFolder {
            asks: None,
            says: None,
            error: None,
            shown: cx.background_executor().now(),
            use_it: cx.focus_handle().tab_stop(true),
            never: cx.focus_handle().tab_stop(true),
        };
        f.set(entry, signs, cx);
        f
    }

    /// The sessions changed, or the tab is new.
    pub(super) fn set(&mut self, entry: &Entry, signs: &myxterm_sessions::Resolved, cx: &App) {
        let logins = Logins::default();
        // A login in a password manager can't be used on this card (VAULT-102): it is said, agreed to or not, not asked.
        let kept = kept_in_a_manager(signs, &logins);
        let now = crate::place::offered(entry).filter(|(_, _, o)| {
            kept.is_none() && (o.credential.as_deref()).is_some_and(|id| logins.name(id).is_some())
        });
        self.says = (now.is_none())
            .then(|| kept.or_else(|| unused_text(signs, &logins)))
            .flatten();
        self.error = None;
        let asks = now.map(|(e, signs, offer)| {
            let session = &crate::place::saved;
            let prod = crate::place::ProdPlaces::now().leads(&e, session);
            let lines = question(&e, &offer, &signs, prod, session);
            (offer, lines)
        });
        if self.asks != asks {
            self.asks = asks;
            self.shown = cx.background_executor().now();
        }
    }

    pub(super) fn asks(&self) -> bool {
        self.asks.is_some()
    }

    /// The login in the question, when its record wasn't read in this run: the question can't name its user yet.
    fn unread(&self) -> Option<String> {
        let id = self.asks.as_ref()?.0.credential.clone()?;
        (!crate::vault_io::is_cached(&id)).then_some(id)
    }
}

impl RdpView {
    /// The question names who signs in: the login's record says it. Read away from this thread; no secret is among it.
    pub(super) fn read_folder_login(&self, cx: &mut Context<Self>) {
        let Some(id) = self.folder.unread() else {
            return;
        };
        let read = crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&[id]));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(())) = read.await {
                let _ = this.update(cx, |v, cx| {
                    let (error, signs) = (v.folder.error.take(), crate::place::signs(&v.entry));
                    v.folder.set(&v.entry, &signs, cx);
                    v.folder.error = error;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn answer_folder(&mut self, use_it: bool, cx: &mut Context<Self>) {
        let Some((offer, _)) = &self.folder.asks else {
            return;
        };
        // A click or key that was on its way when the question came up.
        let now = cx.background_executor().now();
        if now.saturating_duration_since(self.folder.shown) < crate::auth_card::TYPE_AHEAD_GRACE {
            return;
        }
        let offer = Box::new(offer.clone());
        cx.emit(RdpEvent::FolderLogin { offer, use_it });
    }

    /// The answer couldn't be saved: nothing is used, and the question stands as the sessions are now.
    pub(crate) fn folder_refused(&mut self, why: String, cx: &mut Context<Self>) {
        self.signs = crate::place::signs(&self.entry);
        self.folder.set(&self.entry, &self.signs, cx);
        self.folder.error = Some(why);
        cx.notify();
    }

    /// At the top of the sign-in card.
    pub(super) fn folder_question(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let error = (self.folder.error.clone()).map(|e| Self::note(e, color::WARN));
        let Some((_, lines)) = &self.folder.asks else {
            let says = (self.folder.says.clone()).map(|t| Self::note(t, color::TEXT_SECONDARY));
            return (says.is_some() || error.is_some()).then(|| {
                div()
                    .debug_selector(|| "rdp-folder-says".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(says)
                    .children(error)
            });
        };
        let button = |id: &'static str, label, focus: &FocusHandle, use_it: bool| {
            crate::workspace::Workspace::button(id, "", label, false)
                .track_focus(focus)
                .debug_selector(move || id.into())
                .on_click(cx.listener(move |this, _, _, cx| this.answer_folder(use_it, cx)))
        };
        Some(
            div()
                .debug_selector(|| "rdp-folder-asks".into())
                .flex()
                .flex_col()
                .gap_1()
                .children((lines.text.iter()).map(|l| Self::note(l.clone(), color::TEXT)))
                .children((lines.original.clone()).map(|o| crate::lang::original_block(None, o)))
                .children(error)
                .child(
                    div()
                        .pt_1()
                        .pb_2()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(button(
                            "rdp-folder-use",
                            tr!(button, ctx = "folder's login", "Use it"),
                            &self.folder.use_it,
                            true,
                        ))
                        .child(button(
                            "rdp-folder-never",
                            tr!(button, ctx = "folder's login", "Never for this session"),
                            &self.folder.never,
                            false,
                        )),
                ),
        )
    }

    #[cfg(test)]
    pub(crate) fn folder_for_test(&self) -> (Vec<String>, Option<String>) {
        let lines = (self.folder.asks.as_ref()).map(|(_, l)| l.text.clone());
        (lines.unwrap_or_default(), self.folder.says.clone())
    }
}
