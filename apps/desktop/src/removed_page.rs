//! Settings > Backups > Recently deleted (SESS-119): each deletion of the last 30 days, with a button that brings its
//! sessions back. The rules and the file are in `myxterm_sessions::removed`.

use super::*;
use myxterm_sessions::removed::{self, Removal};

/// Rows shown before "Show all".
const SHOWN: usize = 5;
/// Session names in a row; the rest are counted.
const NAMED: usize = 3;

#[derive(Default)]
pub(crate) struct Removed {
    list: Vec<Removal>,
    /// For the list: how many of each record's sessions are missing, and what the row says.
    rows: Vec<(usize, String)>,
    error: Option<String>,
    loaded: bool,
    /// The saved sessions as they were when the list was read.
    revision: u64,
    show_all: bool,
}

/// "db-1, db-2, db-3 and 9 more".
fn names_text(missing: &[&Entry]) -> String {
    let names = (missing.iter().take(NAMED))
        .map(|e| match e.name.trim() {
            "" => e.label(),
            name => name.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    match missing.len().saturating_sub(NAMED) {
        0 => names,
        more => trn!(
            n = more,
            one = "{names} and {n} more",
            other = "{names} and {n} more",
            names = names
        ),
    }
}

impl Workspace {
    /// Before a deletion: what it takes is written down first, so nothing is lost in between. A deletion that is
    /// refused afterwards leaves a record nobody sees: its sessions are still here.
    pub(super) fn keep_removed(
        &self,
        sessions: &[String],
        folders: &[Vec<String>],
    ) -> Result<(), String> {
        let Some(store) = self.store.as_ref() else {
            return Ok(());
        };
        let now = crate::file_list::now_secs();
        let removal = Removal::of(store, sessions, folders, now);
        removed::keep(&removed::path_for(store), removal).map_err(|e| e.to_string())
    }

    /// Reads the list off the interface's thread.
    pub(super) fn removed_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        self.removed.revision = store.revision();
        let (path, here) = (removed::path_for(store), removed::ids(store));
        let read = cx.background_spawn(async move {
            let list = removed::list(&path, &here, crate::file_list::now_secs())
                .map_err(|e| e.to_string())?;
            let missing: Vec<Vec<Entry>> = (list.iter())
                .map(|r| r.missing(&here).into_iter().cloned().collect())
                .collect();
            Ok::<_, String>((list, missing))
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |ws, cx| {
                let r = &mut ws.removed;
                r.loaded = true;
                (r.list, r.rows, r.error) = match read {
                    Ok((list, missing)) => {
                        let rows = (missing.iter())
                            .map(|m| (m.len(), names_text(&m.iter().collect::<Vec<_>>())))
                            .collect();
                        (list, rows, None)
                    }
                    Err(e) => (Vec::new(), Vec::new(), Some(e)),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs after every change of the workspace: a list that was read once follows the saved sessions.
    pub(super) fn removed_after_change(&mut self, cx: &mut Context<Self>) {
        if self.removed.loaded
            && (self.store.as_ref()).is_some_and(|s| s.revision() != self.removed.revision)
        {
            self.removed_refresh(cx);
        }
    }

    fn restore_removed(&mut self, at: usize, cx: &mut Context<Self>) {
        let (Some(r), Some((n, _))) = (self.removed.list.get(at), self.removed.rows.get(at)) else {
            return;
        };
        let done = trn!(
            n = *n,
            one = "{n} session is back.",
            other = "{n} sessions are back."
        );
        let op = r.restore();
        self.tree_apply_or_say(op, done, cx);
        cx.notify();
    }

    fn ask_forget_removed(&mut self, cx: &mut Context<Self>) {
        let n: usize = self.removed.rows.iter().map(|(n, _)| n).sum();
        self.in_main(cx, move |ws, window, cx| {
            ws.ask_modal(
                || sidebar_tree::Confirm {
                    title: tr!(safety, "Forget the deleted sessions?").into(),
                    lines: vec![trn!(
                        safety,
                        n = n,
                        one = "{n} deleted session can't be brought back from this list any more. Backups that have it stay.",
                        other = "{n} deleted sessions can't be brought back from this list any more. Backups that have them stay."
                    )],
                    prod: 0,
                    button: tr!(button, "Forget them").into(),
                    alt: None,
                    action: sidebar_tree::ConfirmAction::ForgetRemoved,
                    at: sidebar_tree::Stop::Cancel,
                },
                window,
                cx,
            )
        });
    }

    pub(super) fn forget_removed(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.store.as_ref().map(removed::path_for) else {
            return;
        };
        if let Err(e) = removed::forget_all(&path) {
            self.banner = Some(tr!("Not changed: {e}.", e = e));
        }
        self.removed_refresh(cx);
    }

    /// "Recently deleted" under the backups; nothing while the saved sessions can't be read.
    pub(super) fn removed_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.store.as_ref()?;
        let r = &self.removed;
        let secondary = color::TEXT_SECONDARY;
        let row = || {
            div()
                .px_4()
                .py_2()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1()
        };
        let mut card = div()
            .debug_selector(|| "removed-card".into())
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(1))
            .flex()
            .flex_col();
        let say = |text: String, col| row().child(div().min_w_0().text_color(c(col)).child(text));
        if let Some(e) = &r.error {
            let text = tr!("The deleted sessions can't be listed: {e}.", e = e);
            card = card.child(say(text, color::PROD_TEXT));
        } else if r.list.is_empty() {
            let text = if r.loaded {
                tr!("Nothing deleted in the last 30 days.")
            } else {
                tr!("Reading the list…")
            };
            card = card.child(say(text.into(), secondary));
        }
        let why = self.tree_lock_reason();
        let shown = if r.show_all { r.list.len() } else { SHOWN };
        for (i, (removal, (n, names))) in r.list.iter().zip(&r.rows).take(shown).enumerate() {
            let restore = Self::button_kind(
                ("removed-restore", i),
                "",
                tr!(button, ctx = "deleted sessions", "Restore"),
                ButtonKind::Ghost,
            )
            .debug_selector(move || format!("removed-restore-{i}"));
            let restore = match why {
                Some(why) => restore
                    .opacity(0.5)
                    .tooltip(crate::files_panel::tip(why, &[])),
                None => {
                    restore.on_click(cx.listener(move |ws, _, _, cx| ws.restore_removed(i, cx)))
                }
            };
            card = card.child(
                row()
                    .border_b_1()
                    .border_color(c(color::SEPARATOR))
                    .child(
                        div()
                            .w(px(130.0))
                            .flex_none()
                            .text_color(c(color::TEXT))
                            .child(backup_page::when(removal.at)),
                    )
                    .child(
                        div()
                            .w(px(150.0))
                            .flex_none()
                            .text_color(c(secondary))
                            .child(trn!(
                                ctx = "backup contents",
                                n = *n,
                                one = "{n} session",
                                other = "{n} sessions"
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.0))
                            .truncate()
                            .text_color(c(secondary))
                            .child(names.clone()),
                    )
                    .child(restore),
            );
        }
        let mut foot = row().text_color(c(secondary)).child(
            div()
                .flex_1()
                .min_w(px(220.0))
                .text_size(px(size::UI_SECONDARY))
                .child(tr!(
                    "Deleted sessions stay here for 30 days, with their folders. Passwords in the keychain are never touched."
                )),
        );
        if r.list.len() > SHOWN {
            let label = backup_page::show_label(r.show_all, r.list.len());
            foot = foot.child(
                Self::button_kind("removed-all", "", label, ButtonKind::Ghost)
                    .debug_selector(|| "removed-all".into())
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.removed.show_all = !ws.removed.show_all;
                        cx.notify();
                    })),
            );
        }
        if !r.list.is_empty() {
            foot = foot.child(
                Self::button_kind(
                    "removed-forget",
                    "",
                    tr!(button, "Forget all…"),
                    ButtonKind::Ghost,
                )
                .debug_selector(|| "removed-forget".into())
                .on_click(cx.listener(|ws, _, _, cx| ws.ask_forget_removed(cx))),
            );
        }
        Some(card.child(foot).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use sidebar_tree::Stop;

    #[test]
    fn a_long_list_is_counted() {
        let e: Vec<Entry> = (1..=5)
            .map(|i| myxterm_sessions::entry(&format!("db-{i}"), "192.0.2.1", None, None))
            .collect();
        let all: Vec<&Entry> = e.iter().collect();
        assert_eq!(names_text(&all[..2]), "db-1, db-2");
        assert_eq!(names_text(&all), "db-1, db-2, db-3 and 2 more");
    }

    #[test]
    fn deleted_sessions_come_back() {
        in_profile("workspace::removed_page::tests::comes_back_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by deleted_sessions_come_back"]
    fn comes_back_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 4);
        cx.simulate_resize(gpui::size(px(1200.0), px(3000.0)));
        let click = |id: &'static str, cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
            cx.simulate_click(at.center(), Modifiers::none());
            cx.run_until_parked();
        };
        let ids = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                let s = ws.store.as_ref().expect("store");
                let mut ids: Vec<String> = s.entries().iter().map(|e| e.id.clone()).collect();
                ids.sort();
                ids
            })
        };
        let before = ids(cx);
        ws.update_in(cx, |ws, window, cx| {
            ws.open_settings(window, cx);
            ws.show_settings_section("Backups", cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("removed-card").is_some());
        assert!(
            cx.debug_bounds("removed-forget").is_none(),
            "nothing to forget"
        );
        let two = before[..2].to_vec();
        ws.update_in(cx, |ws, window, cx| {
            ws.request_delete(two, Vec::new(), window, cx)
        });
        cx.run_until_parked();
        ws.update_in(cx, |ws, window, cx| {
            ws.close_confirm(Stop::Confirm, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(ids(cx).len(), 2);
        // The page that is open follows, also after the undo stack is gone.
        ws.update(cx, |ws, _| ws.tree.undo.clear());
        click("removed-restore-0", cx);
        assert_eq!(ids(cx), before, "the same sessions, ids included");
        assert!(cx.debug_bounds("removed-restore-0").is_none());
        // Forgotten for good, after a question that Enter doesn't confirm.
        ws.update(cx, |ws, cx| {
            ws.tree_undo(None, cx);
        });
        cx.run_until_parked();
        assert_eq!(ids(cx).len(), 2, "the restore was undone");
        click("removed-forget", cx);
        assert!(ws.read_with(cx, |ws, _| {
            ws.tree
                .confirm
                .as_ref()
                .is_some_and(|c| c.at == Stop::Cancel)
        }));
        ws.update_in(cx, |ws, window, cx| {
            ws.close_confirm(Stop::Confirm, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("removed-restore-0").is_none());
        assert!(cx.debug_bounds("removed-forget").is_none());
        // A locked tree lists them and restores nothing.
        let one = vec![ids(cx)[0].clone()];
        ws.update_in(cx, |ws, window, cx| {
            ws.request_delete(one, Vec::new(), window, cx);
            ws.close_confirm(Stop::Confirm, window, cx);
            ws.tree.locked = true;
            cx.notify();
        });
        cx.run_until_parked();
        click("removed-restore-0", cx);
        assert_eq!(ids(cx).len(), 1);
    }
}
