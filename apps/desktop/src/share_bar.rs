//! The bar at the top of the screen while this computer's screen is shared (SRV-102): somebody wants to see it, who sees
//! it, who controls it. Everything a guest gets is given here, by a person's press (review `VNC_SERVER_R1`, M4, M5, M7).
//!
//! No action, key binding, palette entry, link, script or agent leads to one of its buttons: they are closures of this
//! window and nothing else calls [`Share::answer`] or [`Share::give`].

use crate::share_screen::Share;
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace};
use gpui::{ClickEvent, Context, Entity, Subscription, Window, div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use std::time::{Duration, Instant};

pub(crate) const WIDTH: f32 = 600.0;
const LOW: f32 = 48.0;
const HIGH: f32 = 176.0;
/// The question at the door has one line more: which program it comes from.
const DOOR: f32 = HIGH + 44.0;

/// Each line below the first one in the low bar.
const LINE: f32 = 20.0;

/// A press sooner than this after a question came was meant for something else.
const FRESH: Duration = Duration::from_millis(500);

/// What the bar is about now. A change of it starts [`FRESH`] anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum About {
    Nobody,
    Knock(u64),
    Watching(usize),
    /// The person wants to give this guest control, and reads what that means.
    Giving(u64),
    Control(u64),
}

pub(crate) struct ShareBar {
    share: Entity<Share>,
    giving: Option<u64>,
    about: About,
    since: Instant,
    /// The last size that was asked for: from, to.
    asked: Option<(f32, f32)>,
    _news: Subscription,
}

impl ShareBar {
    pub fn new(share: Entity<Share>, cx: &mut Context<Self>) -> ShareBar {
        ShareBar {
            _news: cx.observe(&share, |_, _, cx| cx.notify()),
            share,
            giving: None,
            about: About::Nobody,
            since: Instant::now(),
            asked: None,
        }
    }

    fn about(&self, cx: &Context<Self>) -> About {
        let s = self.share.read(cx).sharing();
        if let Some(id) = s.in_control() {
            return About::Control(id);
        }
        if let Some(g) = s.knocking().first() {
            return About::Knock(g.id);
        }
        let there = |id: &u64| s.present().iter().any(|g| g.id == *id);
        match (self.giving.filter(there), s.present().len()) {
            (Some(id), _) => About::Giving(id),
            (None, 0) => About::Nobody,
            (None, n) => About::Watching(n),
        }
    }

    /// Whether a press is meant for what is shown. Only the mouse: the bar can have the keyboard after a click in it, and
    /// what the person types next is meant for something else.
    fn meant(&self, e: &ClickEvent) -> bool {
        matches!(e, ClickEvent::Mouse(_)) && (cfg!(test) || self.since.elapsed() >= FRESH)
    }

    /// The window as high as what it shows.
    fn fit(&mut self, high: f32, window: &Window, cx: &mut Context<Self>) {
        let now = f32::from(window.viewport_size().height);
        if (now - high).abs() <= 2.0 || now <= 0.0 {
            self.asked = None;
            return;
        }
        if self.asked.replace((now, high)) == Some((now, high)) {
            return;
        }
        let handle = window.window_handle();
        // The library's own call would take the keyboard. Between its handlers, as in `share_screen`.
        cx.spawn(async move |_, cx| {
            let number = handle.update(cx, |_, w, _| crate::platform::window_number(w));
            if let Ok(number) = number {
                myxterm_window_guard::stretch(number, high / now);
            }
        })
        .detach();
    }

    fn text(&self, about: About, cx: &Context<Self>) -> (u32, String) {
        let s = self.share.read(cx);
        match about {
            About::Nobody => (color::TEXT_SECONDARY, tr!("Nobody sees this screen now.").into()),
            About::Knock(_) => (
                color::TEXT,
                tr!(safety, "Somebody on this computer, or behind a tunnel to it, knows the password and wants to see this screen. MyXterm can't tell who it is: ask the person you gave the password to.").into(),
            ),
            About::Watching(n) => match s.sharing().away() {
                Some(_) => (color::WARN, tr!("This screen is shared. The guest sees grey now.").into()),
                None => (
                    color::WARN,
                    trn!(n = n, one = "{n} guest sees this screen.", other = "{n} guests see this screen."),
                ),
            },
            About::Giving(_) => (
                color::TEXT,
                tr!(safety, "Who controls this computer can do everything you can do here. That includes saved passwords and every server you can reach.").into(),
            ),
            About::Control(_) => (color::PROD_TEXT, tr!(safety, "A guest controls this computer.").into()),
        }
    }

    fn buttons(&self, about: About, cx: &mut Context<Self>) -> gpui::Div {
        let row = div().flex().flex_none().items_center().gap_2();
        let share = |v: &Self| v.share.clone();
        let press = |id, label, kind| Workspace::button_kind(id, "", label, kind);
        match about {
            About::Nobody => {}
            About::Knock(id) => {
                let locked = crate::workspace::app_lock::locked();
                return row
                    .when(locked, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "share-locked".into())
                                .child(tr!("Unlock MyXterm to let somebody in.")),
                        )
                    })
                    .children((!locked).then(|| {
                        press("share-look", tr!("Only look"), ButtonKind::Secondary)
                            .debug_selector(|| "share-look".into())
                            .on_click(cx.listener(move |v, e, _, cx| {
                                if v.meant(e) {
                                    share(v).update(cx, |s, cx| s.answer(id, true, cx));
                                }
                            }))
                    }))
                    .child(
                        press("share-no", tr!(ctx = "share", "No"), ButtonKind::Secondary)
                            .debug_selector(|| "share-no".into())
                            .on_click(cx.listener(move |v, e, _, cx| {
                                if v.meant(e) {
                                    share(v).update(cx, |s, cx| s.answer(id, false, cx));
                                }
                            })),
                    );
            }
            About::Giving(id) => {
                return row
                    .child(
                        press(
                            "share-give",
                            tr!(safety, "Give control"),
                            ButtonKind::Danger,
                        )
                        .debug_selector(|| "share-give".into())
                        .on_click(cx.listener(move |v, e, _, cx| {
                            if v.meant(e) {
                                v.giving = None;
                                share(v).update(cx, |s, cx| s.give(id, cx));
                            }
                        })),
                    )
                    .child(
                        press(
                            "share-not",
                            tr!(ctx = "share", "Cancel"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.giving = None;
                            cx.notify();
                        })),
                    );
            }
            About::Watching(_) => {
                let one = self
                    .share
                    .read(cx)
                    .sharing()
                    .present()
                    .first()
                    .map(|g| g.id);
                let free = self.share.read(cx).may_give();
                let row = row.when_some(one.filter(|_| free), |d, id| {
                    d.child(
                        press(
                            "share-give-ask",
                            tr!("Give control\u{2026}"),
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "share-give-ask".into())
                        .on_click(cx.listener(move |v, e, _, cx| {
                            if v.meant(e) {
                                share(v).update(cx, |s, cx| s.count_prod(cx));
                                v.giving = Some(id);
                                cx.notify();
                            }
                        })),
                    )
                });
                return row.child(self.end(cx));
            }
            About::Control(_) => {
                return row
                    .child(
                        // Works at once, whoever presses it: it can only take from the guest.
                        press(
                            "share-back",
                            tr!(safety, ctx = "share", "Take back"),
                            ButtonKind::Primary,
                        )
                        .debug_selector(|| "share-back".into())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            share(v).update(cx, |s, cx| s.take_back(cx));
                        })),
                    )
                    .child(self.end(cx));
            }
        }
        row.child(self.end(cx))
    }

    fn end(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        Workspace::button_kind(
            "share-end",
            "",
            tr!(ctx = "share", "End"),
            ButtonKind::Secondary,
        )
        .debug_selector(|| "share-end".into())
        .on_click(cx.listener(|v, _, _, cx| v.share.update(cx, |s, cx| s.end(cx))))
    }
}

/// The key that takes control back without the mouse. The helper looks for it, and only on Windows so far.
pub(crate) fn key_back() -> Option<&'static str> {
    cfg!(windows).then(|| tr!(safety, "Ctrl+Alt+Backspace takes control back, too."))
}

/// Another program's word, not ours.
pub(crate) fn quoted(name: &str) -> String {
    format!("\u{201c}{name}\u{201d}")
}

impl Render for ShareBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let about = self.about(cx);
        if about != self.about {
            (self.about, self.since) = (about, Instant::now());
        }
        let card = matches!(about, About::Knock(_) | About::Giving(_));
        let soon = self.share.read(cx).soon() && !card;
        let control = matches!(about, About::Control(_));
        let key = key_back().filter(|_| control || matches!(about, About::Giving(_)));
        let high = match about {
            About::Knock(_) => DOOR,
            About::Giving(_) => HIGH + key.map_or(0.0, |_| LINE),
            _ => LOW + LINE * f32::from(u8::from(soon) + u8::from(key.is_some())),
        };
        self.fit(high, window, cx);
        let (col, text) = self.text(about, cx);
        let prod = self.share.read(cx).prod_open();
        let door = self.share.read(cx).sharing().knocking().first();
        let program = door
            .and_then(|g| g.program.as_ref())
            .map(|p| p.name().to_string());
        div()
            .size_full()
            .overflow_hidden()
            .flex()
            .when(card, |d| d.flex_col())
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .bg(c(color::SURFACE))
            .border_2()
            .border_color(c(if control { color::PROD } else { color::WARN }))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().debug_selector(|| "share-text".into()).text_color(c(col)).child(text))
                    .when(matches!(about, About::Giving(_)), |d| {
                        d.child(div().text_color(c(color::TEXT_SECONDARY)).child(tr!(safety, "MyXterm itself takes no input until you take control back.")))
                            .when(prod > 0, |d| {
                                d.child(div().text_color(c(color::PROD_TEXT)).child(trn!(
                                    n = prod,
                                    one = "{n} production session is open.",
                                    other = "{n} production sessions are open."
                                )))
                            })
                    })
                    .when(matches!(about, About::Knock(_)), |d| {
                        d.children(program.map(|p| {
                            div()
                                .debug_selector(|| "share-program".into())
                                .flex()
                                .flex_wrap()
                                .gap_x_2()
                                .child(tr!(safety, "Program on this computer (a hint, no proof):"))
                                .child(div().font_family(theme::MONO_FONT).child(quoted(&p)))
                        }))
                        .child(div().text_color(c(color::TEXT_SECONDARY)).child(tr!(safety, "Never share your screen with somebody who called you or wrote to you out of the blue.")))
                    })
                    .children(key.map(|k| {
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(k)
                    }))
                    .when(soon, |d| {
                        d.child(div().text_size(px(size::UI_SECONDARY)).text_color(c(color::TEXT_SECONDARY)).child(tr!("Sharing ends in 5 minutes.")))
                    }),
            )
            .child(self.buttons(about, cx))
    }
}
