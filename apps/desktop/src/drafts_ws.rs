//! Drafts of unsaved text in the main window (EDIT-103): the choice in Settings > Files with what the last run left, and the bar
//! that tells of it at the start.

use super::*;
use crate::drafts::{self, Keep};
use crate::file_list::display_name;
use myxterm_l10n::trn;

impl Workspace {
    /// The choice, unless it would delete texts that are still listed.
    pub(super) fn choose_drafts(&mut self, keep: Keep, cx: &mut Context<Self>) {
        if drafts::choose(keep, cx) {
            self.editor_drafts = keep;
            self.save_settings();
        }
        cx.notify();
    }

    /// "Delete all and switch off". The first press asks.
    fn drafts_delete_all(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.drafts_all_armed, true) {
            return cx.notify();
        }
        self.drafts_all_armed = false;
        self.editor_drafts = Keep::Never;
        self.save_settings();
        drafts::delete_all(cx);
        cx.notify();
    }

    pub(super) fn drafts_control(&self, enabled: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let choice = Keep::ALL.iter().position(|k| *k == drafts::keep(cx));
        let rows = drafts::left(cx).iter().enumerate().map(|(i, l)| {
            let name = display_name(&l.about.path).into_owned();
            let host = drafts::place(&l.about.whose, l.about.environment.as_deref());
            let host = display_name(&host).into_owned();
            let (copy, delete) = (l.id.clone(), l.id.clone());
            let armed = self.drafts_armed.as_ref() == Some(&l.id);
            let says = match armed {
                true => tr!(button, "Press again to delete"),
                false => tr!(button, ctx = "drafts", "Delete"),
            };
            div()
                .debug_selector(move || format!("draft-{i}"))
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id(("draft-path", i))
                                .truncate()
                                .child(name.clone())
                                .tooltip(crate::files_panel::tip(name, &[])),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(format!("{host} \u{b7} {}", when(l.about.at))),
                        ),
                )
                .child(
                    Self::button_kind(
                        ("draft-copy", i),
                        "",
                        tr!(button, ctx = "drafts", "Copy"),
                        ButtonKind::Secondary,
                    )
                    .debug_selector(move || format!("draft-copy-{i}"))
                    .on_click(cx.listener(move |_, _, _, cx| drafts::copy(&copy, cx))),
                )
                .child(
                    Self::button_kind(
                        ("draft-delete", i),
                        "",
                        says,
                        if armed {
                            ButtonKind::Danger
                        } else {
                            ButtonKind::Secondary
                        },
                    )
                    .debug_selector(move || format!("draft-delete-{i}"))
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        if ws.drafts_armed.as_ref() == Some(&delete) {
                            ws.drafts_armed = None;
                            drafts::delete(&delete, cx);
                        } else {
                            ws.drafts_armed = Some(delete.clone());
                        }
                        cx.notify();
                    })),
                )
        });
        let rows: Vec<_> = rows.collect();
        let copied = drafts::copied(cx).map(|n| display_name(n).into_owned());
        let unread = drafts::unread(cx);
        let all = drafts::delete_all_says(cx).map(|says| match self.drafts_all_armed {
            true => tr!(safety, "Press again: {discard}", discard = says),
            false => says,
        });
        let note = drafts::note(cx).map(|n| display_name(n).into_owned());
        div()
            .w(px(360.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.segments_live(
                "set-editor-drafts",
                &[
                    tr!(ctx = "keep drafts", "Never"),
                    tr!(ctx = "keep drafts", "Not from PROD"),
                    tr!(ctx = "keep drafts", "Always"),
                ],
                choice.unwrap_or(0),
                enabled,
                cx,
                |ws, i, _, cx| ws.choose_drafts(Keep::ALL[i.min(2)], cx),
            ))
            .children(note.map(|n| {
                div()
                    .debug_selector(|| "drafts-note".into())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(n)
            }))
            .when(!rows.is_empty(), |d| {
                d.child(
                    div()
                        .id("drafts-left")
                        .max_h(px(240.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_size(px(size::UI_SECONDARY))
                        .child(
                            div()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(tr!("Unsaved when MyXterm last ended. Open the file to put its text back in.")),
                        )
                        .children(rows),
                )
            })
            .children(copied.map(|n| {
                div()
                    .debug_selector(|| "drafts-copied".into())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(n)
            }))
            .when(unread > 0, |d| {
                d.child(
                    div()
                        .debug_selector(|| "drafts-unread".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(size::UI_SECONDARY))
                        .child(div().flex_1().min_w_0().child(trn!(
                            n = unread,
                            one = "{n} draft can\u{2019}t be read on this computer: its key is missing, or it is damaged.",
                            other = "{n} drafts can\u{2019}t be read on this computer: their key is missing, or they are damaged."
                        )))
                        .child(
                            Self::button_kind(
                                "drafts-unread-delete",
                                "",
                                tr!(button, ctx = "drafts", "Delete"),
                                ButtonKind::Secondary,
                            )
                            .debug_selector(|| "drafts-unread-delete".into())
                            .on_click(cx.listener(|_, _, _, cx| drafts::delete_unread(cx))),
                        ),
                )
            })
            .children(all.map(|says| {
                Self::button_kind("drafts-delete-all", "", says, ButtonKind::Danger)
                    .debug_selector(|| "drafts-delete-all".into())
                    .on_click(cx.listener(|ws, _, _, cx| ws.drafts_delete_all(cx)))
            }))
            .into_any_element()
    }

    /// At the start, while the last run left some: how many, and the way to them. Nothing is opened by itself.
    pub(super) fn drafts_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let n = drafts::told(cx);
        let text = trn!(
            n = n,
            one = "MyXterm ended with unsaved text in {n} file. An encrypted draft of it was kept.",
            other =
                "MyXterm ended with unsaved text in {n} files. Encrypted drafts of them were kept."
        );
        (n > 0).then(|| {
            div()
                .debug_selector(|| "drafts-bar".into())
                .min_h(px(30.0))
                .py_1()
                .flex_none()
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(size::UI_SECONDARY))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .bg(c(color::SURFACE))
                .text_color(c(color::TEXT))
                .child(icon("info", 14.0, color::TEXT_SECONDARY))
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    Self::button_kind(
                        "drafts-show",
                        "",
                        tr!(button, ctx = "drafts", "Show"),
                        ButtonKind::Secondary,
                    )
                    .debug_selector(|| "drafts-show".into())
                    .h(px(22.0))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        drafts::seen(cx);
                        ws.open_settings(window, cx);
                        ws.show_settings_section("Files", cx); // l10n: not-ui section key
                    })),
                )
                .child(
                    focusable_flat(div().id("drafts-close"))
                        .debug_selector(|| "drafts-close".into())
                        .size(px(22.0))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .tooltip(crate::files_panel::tip(tr!(ctx = "banner", "Dismiss"), &[]))
                        .on_click(cx.listener(|ws, _, window, cx| {
                            drafts::seen(cx);
                            ws.refocus_active(window, cx);
                            cx.notify();
                        }))
                        .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use myxterm_drafts::{About, Key, Store, Whose};

    #[test]
    fn what_a_crash_left_is_told_and_listed() {
        in_profile("workspace::drafts_ws::tests::told_child");
    }

    fn click(what: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(what).expect(what).center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    #[ignore = "child"]
    fn told_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        assert!(cx.debug_bounds("drafts-bar").is_none());
        let dir = myxterm_paths::drafts_dir().expect("a profile");
        assert!(!dir.exists(), "off, nothing is made");
        {
            let key = Key::get_or_make(&*crate::sync_disk::secrets(), &dir).expect("key");
            let s = Store::open(&dir, key).expect("opens");
            let about = About {
                whose: Whose::Server {
                    label: "ops@files.example".into(),
                    keys: None,
                    way: String::new(),
                    words: "ops@files.example".into(),
                },
                path: "/srv/app.conf".into(),
                environment: None,
                encoding: "UTF-8".into(),
                base: String::new(),
                older: false,
                at: drafts::now(),
            };
            s.put(&s.id(), &about, "the lost text").expect("put");
        }
        cx.update(|_, cx| drafts::start(Keep::Always, cx));
        ws.update(cx, |ws, _| ws.editor_drafts = Keep::Always);
        cx.run_until_parked();
        click("drafts-show", cx);
        assert!(cx.debug_bounds("drafts-bar").is_none());
        ws.update_in(cx, |ws, window, cx| {
            let s = ws.settings_search.clone().expect("a search");
            s.update(cx, |s, cx| s.set_text("drafts of unsaved", cx));
            window.refresh();
        });
        cx.run_until_parked();
        // Another choice would delete it.
        ws.update(cx, |ws, cx| ws.choose_drafts(Keep::Never, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("drafts-note").is_some());
        assert_eq!(
            crate::app_settings::load().0.editor_drafts,
            Keep::Never,
            "never saved yet"
        );
        ws.read_with(cx, |ws, _| assert_eq!(ws.editor_drafts, Keep::Always));
        click("draft-copy-0", cx);
        assert!(
            cx.read_from_clipboard().is_none(),
            "nobody said that it isn't production: the first press asks"
        );
        click("draft-copy-0", cx);
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(text.as_deref(), Some("the lost text"));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(61));
        cx.run_until_parked();
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        assert_ne!(
            text.as_deref(),
            Some("the lost text"),
            "a password stays a minute"
        );
        click("draft-delete-0", cx);
        assert!(cx.debug_bounds("draft-0").is_some(), "the first press asks");
        click("draft-delete-0", cx);
        assert!(cx.debug_bounds("draft-0").is_none());
        ws.update(cx, |ws, cx| ws.choose_drafts(Keep::NotProd, cx));
        assert_eq!(crate::app_settings::load().0.editor_drafts, Keep::NotProd);
        ws.update(cx, |ws, cx| ws.choose_drafts(Keep::Never, cx));
        cx.run_until_parked();
        assert!(!dir.exists());
        assert!(
            Key::get(&*crate::sync_disk::secrets(), &dir)
                .expect("keychain")
                .is_none()
        );
    }
}
