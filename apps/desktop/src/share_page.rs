//! Network tools > Servers > This screen (SRV-102): what is shared, for how long, and the password for one guest.
//! Shown only where [`share_screen::offered`] says so.

use crate::nettools_view::{caption, form_card, form_row};
use crate::servers_stand::{chip, warning};
use crate::share_lock;
use crate::share_screen::Share;
use crate::theme::{self, c, color};
use crate::workspace::{ButtonKind, Workspace};
use gpui::{ClipboardItem, Context, Window, div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use std::time::Duration;

/// Minutes offered before the start.
const AFTER: [u64; 3] = [15, 30, 60];

/// What the VNC password is worth (code review C4). On the page before the start and while the screen is shared.
fn worth() -> &'static str {
    tr!(
        safety,
        "VNC encrypts nothing, only the tunnel does. Whoever runs the server at its far end, or can read along there, sees this screen and every key the guest types, and can take the guest's place."
    )
}

/// From this computer to a server that the guest reaches, too: the same port there, for that server's own users only.
fn tunnel(port: u16) -> String {
    format!("ssh -R 127.0.0.1:{port}:127.0.0.1:{port} user@server")
}

impl Share {
    fn before(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let mut after = div().flex().flex_wrap().gap_2();
        for (i, m) in AFTER.into_iter().enumerate() {
            let time = Duration::from_secs(m * 60);
            let label = trn!(
                ctx = "share",
                n = m as usize,
                one = "{n} minute",
                other = "{n} minutes"
            );
            after = after.child(
                chip(("share-after", i), self.after == time, label).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.after = time;
                        cx.notify();
                    },
                )),
            );
        }
        let displays = cx.displays();
        let mut body = div().flex().flex_col().gap_3();
        if displays.len() > 1 {
            let main = cx.primary_display().map(|d| d.id());
            let mut which = div().flex().flex_wrap().gap_2();
            for (i, d) in displays.into_iter().enumerate() {
                let (id, size) = (d.id(), d.bounds().size);
                let on = self.monitor.or(main) == Some(id);
                let label = tr!(
                    "Monitor {n}, {w} \u{d7} {h}",
                    n = i + 1,
                    w = f32::from(size.width) as u32,
                    h = f32::from(size.height) as u32
                );
                which = which.child(chip(("share-monitor", i), on, label).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.monitor = Some(id);
                        cx.notify();
                    },
                )));
            }
            body = body.child(form_row(
                tr!(ctx = "network tools form", "Screen"),
                which.into_any_element(),
            ));
        }
        body.child(form_row(
            tr!(ctx = "network tools form", "Reached from"),
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(tr!("This computer only"))
                .child(caption(tr!(
                    "For somebody far away you start an SSH tunnel yourself, in a terminal outside of MyXterm. MyXterm's own tunnels don't lead to this screen."
                )))
                .child(caption(worth()))
                .into_any_element(),
        ))
        .child(form_row(
            tr!(ctx = "network tools form", "Stops after"),
            after.into_any_element(),
        ))
        .child(form_row(
            tr!(ctx = "network tools form", "Not shown"),
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(match cfg!(windows) {
                    true => tr!("MyXterm's own windows, Windows' own questions, the lock screen"),
                    false => tr!("MyXterm's own windows, the lock screen"),
                })
                .when(cfg!(target_os = "linux"), |d| {
                    d.child(
                        caption(tr!(safety, "Small pictures of windows over your desktop's taskbar or dock can show a guest what is in MyXterm. Don't open them while somebody looks."))
                            .debug_selector(|| "share-previews".into()),
                    )
                })
                .child(caption(tr!(
                    "You are asked about each guest. A guest only looks until you give control."
                )))
                .child(caption(tr!(safety, "Who controls this computer can do everything you can do here. That includes saved passwords and every server you can reach.")))
                .when(cfg!(target_os = "linux"), |d| {
                    d.child(
                        caption(tr!(safety, "A guest with control can take a picture of your screen with your desktop's tools. MyXterm's windows are in it."))
                            .debug_selector(|| "share-screenshot".into()),
                    )
                })
                .into_any_element(),
        ))
    }

    fn during(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let address = self.address();
        let head = match (&address, self.sharing().present().len()) {
            (None, _) => tr!(ctx = "share", "Starting\u{2026}").to_string(),
            (_, 0) => tr!("Ready. Nobody sees this screen now.").into(),
            (_, n) => trn!(
                n = n,
                one = "{n} guest sees this screen.",
                other = "{n} guests see this screen."
            ),
        };
        let mut body = div().flex().flex_col().gap_3().child(
            div()
                .debug_selector(|| "share-head".into())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c(color::WARN))
                .child(head),
        );
        if self.sharing().lock_unknown() {
            body = body.child(
                div().debug_selector(|| "share-lock-unknown".into()).child(warning(
                    tr!(safety, "MyXterm can't ask this system whether the screen is locked. End the sharing before you lock the screen or go away.").into(),
                )),
            );
        }
        if let Some(at) = address {
            let text = at.clone();
            body = body
                .child(form_row(
                    tr!(ctx = "network tools form", "VNC address"),
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().font_family(theme::MONO_FONT).child(at))
                        .child(
                            Workspace::button(
                                "share-copy",
                                "copy",
                                tr!(ctx = "network tools", "Copy"),
                                false,
                            )
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            }),
                        )
                        .into_any_element(),
                ))
                .child(form_row(
                    tr!(ctx = "network tools form", "From far away"),
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(self.sharing().port().map(|port| {
                            let line = tunnel(port);
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .debug_selector(|| "share-tunnel".into())
                                        .font_family(theme::MONO_FONT)
                                        .child(line.clone()),
                                )
                                .child(
                                    Workspace::button(
                                        "share-tunnel-copy",
                                        "copy",
                                        tr!(ctx = "network tools", "Copy"),
                                        false,
                                    )
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(line.clone()));
                                    }),
                                )
                        }))
                        .child(caption(tr!(
                            "In a terminal outside of MyXterm, with your own server. The guest then connects on that server."
                        )))
                        .child(caption(worth()))
                        .into_any_element(),
                ))
                .child(form_row(
                    tr!(ctx = "network tools form", "Password"),
                    self.password_row(cx).into_any_element(),
                ));
        }
        body
    }

    /// In clear only while the helper says that the whole picture is covered (review M9).
    fn password_row(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let row = div().flex().flex_wrap().items_center().gap_2();
        let new = |cx: &mut Context<Self>| {
            Workspace::button("share-new", "", tr!("New password"), false)
                .debug_selector(|| "share-new".into())
                .on_click(cx.listener(|s, _, _, cx| s.new_password(cx)))
        };
        if self.password().is_none() {
            return row
                .child(
                    div()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("used up; each one is for one guest")),
                )
                .child(new(cx));
        }
        if !self.show {
            return row
                .child(
                    div()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("not shown any more")),
                )
                .child(
                    Workspace::button("share-show", "", tr!(ctx = "network tools", "Show"), false)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.show = true;
                            cx.notify();
                        })),
                );
        }
        share_lock::secret();
        let covered = self.covered();
        let shown = self.password().filter(|_| covered).map(|p| {
            div()
                .debug_selector(|| "share-secret".into())
                .font_family(theme::MONO_FONT)
                .child(p.show().to_string())
        });
        row.children(shown)
            .child(
                Workspace::button(
                    "share-secret-copy",
                    "copy",
                    tr!(ctx = "network tools", "Copy"),
                    false,
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    if let Some(p) = s.password().cloned() {
                        s.copied = Some(crate::secret_copy::copy(p.show(), cx));
                        cx.notify();
                    }
                })),
            )
            .child(
                Workspace::button("share-hide", "", tr!(ctx = "network tools", "Hide"), false)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.show = false;
                        s.copied = None;
                        cx.notify();
                    })),
            )
            .child(caption(tr!(
                "Guests see grey while a password is shown here."
            )))
            .children((self.copied).map(|done| caption(crate::secret_copy::words(done))))
    }
}

impl Render for Share {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.running();
        let body = match running {
            true => self.during(cx),
            false => self.before(cx),
        };
        let button = match running {
            true => Workspace::button_kind(
                "share-stop",
                "close",
                tr!("Stop sharing"),
                ButtonKind::Secondary,
            )
            .debug_selector(|| "share-stop".into())
            .on_click(cx.listener(|s, _, _, cx| s.end(cx))),
            false => Workspace::button_kind(
                "share-start",
                "chevron-right",
                tr!("Share this screen"),
                ButtonKind::Primary,
            )
            .debug_selector(|| "share-start".into())
            .on_click(cx.listener(|s, _, _, cx| s.start(cx))),
        };
        let earlier = self.earlier(cx);
        let more = self.may_have_more();
        let body = body
            .child(warning(
                tr!(safety, "Never share your screen with somebody who called you or wrote to you out of the blue.").into(),
            ))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_color(c(color::ERROR)).child(e))
            })
            .when_some(self.note.clone(), |d, n| {
                d.child(div().text_color(c(color::TEXT_SECONDARY)).child(n))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when(more, |d| {
                        d.child(
                            div()
                                .max_w(px(300.0))
                                .text_color(c(color::WARN))
                                .child(tr!("Sharing ends in 5 minutes.")),
                        )
                        .child(
                            Workspace::button("share-longer", "clock", tr!("30 minutes more"), false)
                                .on_click(cx.listener(|s, _, _, cx| s.longer(cx))),
                        )
                    })
                    .child(button),
            )
            .children(earlier);
        form_card().child(body)
    }
}
