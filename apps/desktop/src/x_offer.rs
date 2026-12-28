//! No X server on this computer (SSH-018): a card over the terminal that says so and leads to how to get one.
//!
//! An overlay, not a pane note: it never resizes the terminal and never takes the keyboard. Shown at most once per
//! session and app run, so ten tabs of one host don't show ten. Nothing is downloaded or started. Whether there is no
//! server is [`myxterm_ssh::X11Why::NoServer`] (macOS and Windows only).

use super::*;
use myxterm_ssh::{X11Status, X11Why};
use std::collections::HashSet;

/// The sessions that have had the card in this run.
#[derive(Default)]
struct Offered(HashSet<String>);

impl gpui::Global for Offered {}

#[cfg(test)]
thread_local! {
    /// What [`TerminalView::look_for_x_server`] finds in tests (the test machine may or may not have a server).
    pub(super) static FOUND_IN_TEST: std::cell::RefCell<Option<X11Status>> = const { std::cell::RefCell::new(None) };
}

/// The user page's section.
fn how_to_url() -> String {
    format!(
        "{}/blob/main/docs/user/X11_FORWARDING.md#install-an-x-server",
        crate::about::REPOSITORY
    )
}

impl TerminalView {
    /// System OpenSSH tabs with X11 on: looks off the UI thread (Windows needs a connection attempt) and offers the
    /// card when there is none. The built-in engine looks for itself and sends a note.
    pub(super) fn look_for_x_server(&mut self, cx: &mut Context<Self>) {
        let Identity::Ssh(t) = &self.identity else {
            return;
        };
        if t.is_builtin() || t.options.x11_mode() == myxterm_sessions::X11Forward::Off {
            return;
        }
        #[cfg(test)]
        let Some(found) = FOUND_IN_TEST.with(|f| f.borrow().clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            #[cfg(not(test))]
            let found = cx
                .background_spawn(async { myxterm_ssh::x11::detect::detect(true) })
                .await;
            let missing = matches!(
                found,
                X11Status::Unavailable {
                    why: X11Why::NoServer,
                    ..
                }
            );
            if missing {
                let _ = this.update(cx, |v, cx| {
                    v.offer_x_server(cx);
                });
            }
        })
        .detach();
    }

    /// Shows the card, unless this session has had it in this run. Whether it is shown.
    pub(super) fn offer_x_server(&mut self, cx: &mut Context<Self>) -> bool {
        let key = match (self.link.session(), &self.identity) {
            (Some(id), _) => id.to_string(),
            (None, Identity::Ssh(t)) => t.label(),
            (None, _) => return false,
        };
        let first = cx.default_global::<Offered>().0.insert(key);
        if first {
            self.x_offer = true;
            cx.notify();
        }
        first
    }

    pub(super) fn x_offer_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let text: SharedString = myxterm_l10n::tr!(
            "No X server on this computer, so remote windows can't open. The session works without them."
        )
        .into();
        let stop = |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        div()
            .absolute()
            .top_2()
            .left_2()
            .right_2()
            .flex()
            .justify_end()
            .child(
                div()
                    .debug_selector(|| "x-offer".into())
                    .occlude()
                    .on_mouse_down(MouseButton::Left, stop)
                    .on_mouse_down(MouseButton::Right, stop)
                    .on_mouse_down(MouseButton::Middle, stop)
                    .min_w_0()
                    .h(px(30.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_SM))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .bg(c(color::SURFACE))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT))
                    .child(crate::assets::icon("warning", 13.0, color::WARN))
                    .child(
                        div()
                            .id("x-offer-text")
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .tooltip(crate::files_panel::tip(text.clone(), &[]))
                            .child(text),
                    )
                    .child(
                        crate::workspace::focusable_flat(Self::strip_button(
                            "x-offer-how",
                            myxterm_l10n::tr!("How to get one"),
                        ))
                        .debug_selector(|| "x-offer-how".into())
                        .flex_none()
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus, cx);
                            crate::offline::open_own(&how_to_url(), cx);
                        })),
                    )
                    .child(
                        crate::workspace::focusable_flat(div().id("x-offer-close"))
                            .debug_selector(|| "x-offer-close".into())
                            .size(px(22.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .tooltip(crate::files_panel::tip(
                                myxterm_l10n::tr!(ctx = "pane note", "Dismiss"),
                                &[],
                            ))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.x_offer = false;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            }))
                            .child(crate::assets::icon("close", 12.0, color::TEXT_TERTIARY)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::type_ahead_tests::{pane, settle};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use myxterm_sshterm::Request;

    fn shown(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        term.read_with(cx, |t, _| t.x_offer)
    }

    fn engine_note() -> Request {
        Request::Note(Note {
            level: NoteLevel::Warn,
            text: "X11 forwarding unavailable: no X server".into(),
            action: Some(NoteAction::GetXServer),
        })
    }

    #[gpui::test]
    fn the_engines_note_becomes_one_card_that_moves_nothing(cx: &mut TestAppContext) {
        let (term, _wire, tx, cx) = pane(cx);
        let before = term.read_with(cx, |t, _| t.session.size());
        tx.try_send(engine_note()).expect("note");
        settle(cx);
        assert!(shown(&term, cx));
        term.read_with(cx, |t, _| {
            assert!(t.notes.is_empty(), "the card replaces the engine's line");
            assert_eq!(t.session.size(), before, "no resize");
        });
        cx.update(|window, cx| assert!(term.read(cx).focus.is_focused(window)));
        let how = cx.debug_bounds("x-offer-how").expect("button");
        cx.simulate_click(how.center(), Modifiers::none());
        assert!(
            cx.opened_url()
                .is_some_and(|u| u.ends_with("X11_FORWARDING.md#install-an-x-server"))
        );
        let close = cx.debug_bounds("x-offer-close").expect("close");
        cx.simulate_click(close.center(), Modifiers::none());
        assert!(!shown(&term, cx));
        cx.update(|window, cx| assert!(term.read(cx).focus.is_focused(window)));
        // Once per session and run: neither this pane nor another of the same session shows it again.
        tx.try_send(engine_note()).expect("note");
        settle(cx);
        assert!(!shown(&term, cx));
        term.read_with(cx, |t, _| {
            assert_eq!(t.notes.len(), 1, "the line without a button instead");
            assert_eq!(t.notes[0].action, None);
        });
        term.update(cx, |t, cx| t.offer_x_server(cx));
        assert!(!shown(&term, cx));
        term.update(cx, |t, cx| {
            t.bind_session(Some("other".into()), false, None);
            t.offer_x_server(cx);
        });
        assert!(shown(&term, cx), "another session has its own");
    }

    #[gpui::test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "the system's ssh and X servers are not in this edition"
    )]
    fn system_openssh_offers_it_only_when_there_is_no_server(cx: &mut TestAppContext) {
        let (term, _wire, _tx, cx) = pane(cx);
        let look = |why, x11: bool, cx: &mut VisualTestContext| {
            FOUND_IN_TEST.with(|f| {
                *f.borrow_mut() = Some(X11Status::Unavailable {
                    reason: "r".into(),
                    why,
                })
            });
            term.update(cx, |t, cx| {
                let Identity::Ssh(s) = &mut t.identity else {
                    panic!("ssh")
                };
                s.options.engine = Some(myxterm_sessions::Engine::System);
                s.options.x11 = x11;
                t.look_for_x_server(cx);
            });
            cx.run_until_parked();
            term.read_with(cx, |t, _| t.x_offer)
        };
        assert!(!look(X11Why::NoServer, false, cx), "X11 is off");
        assert!(!look(X11Why::XQuartzStopped, true, cx), "its own button");
        assert!(!look(X11Why::Other, true, cx), "Linux and the rest");
        assert!(look(X11Why::NoServer, true, cx));
        FOUND_IN_TEST.with(|f| *f.borrow_mut() = None);
    }
}
