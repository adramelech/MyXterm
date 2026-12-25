//! Files as root (SFTP-101) in the Files panel: the card that starts it, the panel shown instead of the normal one while
//! it is on, its marks, and its end. The rules are in `docs/design/SUDO_FILES.md`.
//!
//! The panel of Files as root is a [`FilesPanel`] of its own on a connection of its own ([`FileConn::as_root`]): it lists
//! folders and opens and saves single files, and has none of the other panel's actions. It hangs on the normal panel and
//! nowhere else, so it goes with the pane.
//!
//! Only [`FilesPanel::root_start`], the handler of the card's button, makes the proof of a press the engine asks for.

use super::*;
use myxterm_files::root::{Lost, Press};

/// The panel shown instead of the normal one.
pub(super) struct Shown {
    panel: Entity<FilesPanel>,
    _sub: Subscription,
}

/// The mark: never "ADMIN" alone, which means a local shell started elevated ([`crate::admin`]).
pub(crate) fn mark_text() -> String {
    format!("{} \u{b7} {}", crate::admin::TAG, tr!(safety, "root files"))
}

/// The tab's plate while Files as root is on in it.
pub(crate) const TAB_TAG: &str = "ROOT"; // l10n: not-ui a plate, the account's own name

fn only_edits_text() -> &'static str {
    tr!("Files as root only opens and saves single files.")
}

/// What saving would lose, one sentence each.
pub(super) fn lost_lines(lost: &[Lost]) -> Vec<String> {
    lost.iter()
        .map(|l| match l {
            Lost::Attributes => {
                tr!(safety, "Its extended attributes can't all be kept.")
            }
            Lost::Acl => tr!(
                safety,
                "Its ACL can't be kept: other users and groups may lose or get access."
            ),
            Lost::Label => tr!(
                safety,
                "Its SELinux label can't be kept: a service may no longer be allowed to read it."
            ),
            Lost::Links => tr!(
                safety,
                "It has other names (hard links): they keep the old content."
            ),
            Lost::Unknown => tr!(
                safety,
                "This server can't say whether it has an ACL or an SELinux label. If it has, they are lost."
            ),
        })
        .map(str::to_string)
        .collect()
}

/// A file that decides who may use sudo: a mistake in it can lock everybody out.
fn decides_about_sudo(path: &str) -> bool {
    path == "/etc/sudoers" || path.starts_with("/etc/sudoers.d/")
}

/// What the save card says besides, as root.
pub(super) fn save_lines(path: &str) -> Vec<String> {
    let mut v = vec![
        tr!(
            safety,
            "It is written as root. Owner, group and permissions stay as they are."
        )
        .to_string(),
    ];
    if decides_about_sudo(path) {
        v.push(
            tr!(
                safety,
                "A mistake in this file can take sudo away from everybody. Keep a root shell open until sudo works again, and check the file with visudo -c."
            )
            .to_string(),
        );
    }
    v
}

impl FilesPanel {
    /// This is the panel of Files as root.
    pub(super) fn is_root(&self) -> bool {
        self.for_root.is_some()
    }

    /// Whether this panel does nothing but open and save single files; says so.
    pub(super) fn only_edits(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_root() {
            self.notice = Some(only_edits_text().into());
            cx.notify();
        }
        self.is_root()
    }

    /// The panel on screen: that of Files as root while there is one.
    pub(crate) fn shown(this: &Entity<FilesPanel>, cx: &App) -> Entity<FilesPanel> {
        (this.read(cx).root.as_ref()).map_or_else(|| this.clone(), |r| r.panel.clone())
    }

    pub(super) fn root_shown(&self) -> Option<Entity<FilesPanel>> {
        Some(self.root.as_ref()?.panel.clone())
    }

    /// The connection of Files as root, on or with copies that wait (for the questions at a close, and the looks at the
    /// copies; for nothing else).
    pub(crate) fn root_conn(&self, cx: &App) -> Option<Entity<FileConn>> {
        Some(self.root.as_ref()?.panel.read(cx).fc.clone())
    }

    /// Whether sudo is being asked for this panel's Files as root (the terminal pane then takes no typing).
    pub(crate) fn sudo_asked(&self, cx: &App) -> myxterm_files::root::SudoAsked {
        (self.root_conn(cx)).map_or_else(Default::default, |c| c.read(cx).sudo_asked())
    }

    /// Files as root is on here, or being started: the tab says so.
    pub(crate) fn root_is_on(&self, cx: &App) -> bool {
        self.root_conn(cx).is_some_and(|c| c.read(cx).root_is_on())
    }

    /// Why Files as root can't be had in this tab, or `None`.
    pub(super) fn root_blocked(&self, cx: &App) -> Option<String> {
        if self.container.is_some() {
            return Some(
                tr!("Files as root isn't for a tab in a container: open a tab on the host itself.")
                    .into(),
            );
        }
        if self.fc.read(cx).engine_link().is_none() {
            return Some(
                tr!("Files as root needs the built-in SSH engine: tick \"Built-in SSH engine\" in this session's Advanced SSH settings and connect again.")
                    .into(),
            );
        }
        None
    }

    /// "Files as root…" (toolbar, palette): asks first; nothing is sent.
    pub(crate) fn ask_root(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.root {
            if !r.panel.read(cx).fc.read(cx).root_is_on() {
                r.panel.clone().update(cx, |p, cx| p.ask_root_again(cx));
            }
            return;
        }
        self.notice = self.root_blocked(cx);
        self.root_card = self.notice.is_none();
        cx.notify();
    }

    fn ask_root_again(&mut self, cx: &mut Context<Self>) {
        self.root_card = true;
        cx.notify();
    }

    /// The card's button: the only place that starts Files as root.
    pub(super) fn root_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let press = Press::by_a_person();
        self.root_card = false;
        let normal = self.for_root.clone().unwrap_or_else(|| self.fc.clone());
        let Some(link) = normal.read(cx).engine_link() else {
            self.notice = self.root_blocked(cx);
            return cx.notify();
        };
        if self.is_root() {
            // Again, with copies that wait: the same connection object, which looks where it goes.
            let started = self.fc.update(cx, |c, cx| c.start_root(&link, press, cx));
            self.notice = started.err();
            return cx.notify();
        }
        let fc = cx.new(|cx| FileConn::as_root(&normal, cx));
        if let Err(why) = fc.update(cx, |c, cx| c.start_root(&link, press, cx)) {
            self.notice = Some(why);
            return cx.notify();
        }
        self.show_root(fc, window, cx);
    }

    /// Puts the panel of Files as root on `fc` in this one's place.
    pub(super) fn show_root(
        &mut self,
        fc: Entity<FileConn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = SshTarget {
            host: self.target_host.clone(),
            ..Default::default()
        };
        let normal = self.fc.clone();
        let (path, hidden) = (self.list.path.clone(), self.list.show_hidden);
        let panel = cx.new(|cx| {
            let mut p = FilesPanel::new(fc, &target, cx);
            // The session's environment changed (BUG-072): from then on PROD asks twice here as well.
            let follow = cx.observe(&normal, |p: &mut Self, normal, cx| {
                let env = normal.read(cx).environment.clone();
                p.fc.update(cx, |c, cx| c.set_environment(env, cx));
            });
            p.for_root = Some(normal);
            // The folder it was opened from.
            p.list.path = path;
            p.list.show_hidden = hidden;
            let me = cx.entity().downgrade();
            let slept = cx.on_system_sleep(move |cx| {
                let _ = me.update(cx, |p, cx| {
                    p.root_end(
                        tr!("Files as root ended: this computer went to sleep.").into(),
                        cx,
                    )
                });
            });
            let me = cx.entity().downgrade();
            let woke = cx.on_system_wake(move |cx| {
                let _ = me.update(cx, |p, cx| {
                    p.root_end(
                        tr!("Files as root ended: this computer went to sleep.").into(),
                        cx,
                    )
                });
            });
            p._subs.extend([slept, woke, follow]);
            p
        });
        let sub = cx.subscribe(&panel, |p, _, ev: &FilesEvent, cx| match ev {
            FilesEvent::RootOver => p.root_over(cx),
            FilesEvent::RootChanged => cx.emit(FilesEvent::RootChanged),
            FilesEvent::Menu { at, keyboard } => cx.emit(FilesEvent::Menu {
                at: *at,
                keyboard: *keyboard,
            }),
            // It asks for nothing else.
            _ => {}
        });
        if self.panel_has_focus(window) {
            let list = panel.read(cx).list_focus.clone();
            window.focus(&list, cx);
        }
        self.root = Some(Shown { panel, _sub: sub });
        cx.emit(FilesEvent::RootChanged);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn show_root_for_test(
        &mut self,
        fc: Entity<FileConn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_root(fc, window, cx);
    }

    /// Ends Files as root in this panel, whichever of the two it is.
    pub(crate) fn root_end(&mut self, why: String, cx: &mut Context<Self>) {
        match &self.root {
            Some(r) => r.panel.clone().update(cx, |p, cx| p.root_end(why, cx)),
            None => self.fc.update(cx, |c, cx| c.end_root(why, cx)),
        }
    }

    /// The connection of Files as root changed: when nothing is left of it, the normal panel comes back.
    pub(super) fn root_look(&mut self, cx: &mut Context<Self>) {
        if self.is_root() && self.fc.read(cx).root_is_over() {
            cx.emit(FilesEvent::RootOver);
        }
    }

    fn root_over(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.root.take() else { return };
        let (focus, why) = {
            let p = r.panel.read(cx);
            let why = match &p.fc.read(cx).conn {
                Conn::Unavailable(why) => Some(why.clone()),
                _ => None,
            };
            ([p.list_focus.clone(), p.nav.focus.clone()], why)
        };
        self.root_focus = Some(focus);
        if self.conn == Conn::Ready && !self.list.path.is_empty() {
            self.refresh(cx);
        }
        self.notice = why;
        cx.emit(FilesEvent::RootChanged);
        cx.notify();
    }

    /// The keyboard was in the panel that went: it comes to the one that is back.
    pub(super) fn take_root_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(gone) = self.root_focus.take()
            && gone.iter().any(|h| h.is_focused(window))
        {
            window.focus(&self.list_focus, cx);
        }
    }

    // ---- Drawing ----

    /// The card before anything is sent: what it does, what ends it, and whose files these are.
    pub(super) fn root_card_row(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.root_card {
            return None;
        }
        let id = CardId::RootStart;
        let owns = self.nav.id == Some(id);
        let host = self.label.clone();
        let lines = [
            tr!(
                safety,
                "MyXterm runs sudo on this connection and asks for its password in the terminal pane. Then this panel opens and saves files as root, one at a time."
            )
            .to_string(),
            tr!(
                safety,
                "These are the files of {host}, also when the terminal has gone on to another server.",
                host = host
            ),
            trn!(
                safety,
                n = myxterm_files::root::ROOT_IDLE.as_secs() / 60,
                one = "It ends after {n} minute without use, when the connection ends, when this computer sleeps, or with End.",
                other = "It ends after {n} minutes without use, when the connection ends, when this computer sleeps, or with End."
            ),
            tr!(
                safety,
                "Locking the screen doesn't end it."
            )
            .to_string(),
        ];
        let mut buttons = div().flex().flex_wrap().gap(px(6.0));
        for (i, &a) in card_actions(id).iter().enumerate() {
            let label = match a {
                CardAction::RootStart => tr!(button, "Open files as root").to_string(),
                _ => tr!(button, ctx = "files card", "Cancel").to_string(),
            };
            buttons = buttons.child(self.card_button(i, a, label, true, cx));
        }
        Some(
            self.card_frame("files-root-card", color::ERROR, owns, cx)
                .debug_selector(|| "files-root-card".into())
                .child(self.card_header(
                    "lock",
                    color::ERROR,
                    tr!(safety, "Files as root on {host}?", host = host),
                ))
                .children(lines.into_iter().map(|l| {
                    div()
                        .text_size(px(11.0))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(l)
                }))
                .child(buttons)
                .child(self.card_hint())
                .into_any_element(),
        )
    }

    /// The header of the panel of Files as root: the host, and below it the mark and End. Neither can be hidden.
    pub(super) fn root_header(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let on = self.fc.read(cx).root_is_on();
        div()
            .id("files-root-binding")
            .flex_none()
            .flex()
            .bg(c(color::SURFACE))
            .border_b_2()
            .border_color(c(color::ERROR))
            .when_some(self.environment.as_deref(), |d, env| d.child(band(env)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(10.0))
                    .py(px(5.0))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon("server", 16.0, color::TEXT_SECONDARY))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family(theme::MONO_FONT)
                                    .text_size(px(size::UI_TEXT))
                                    .text_color(c(color::TEXT))
                                    .child(self.label.clone()),
                            )
                            .when_some(self.environment.as_deref(), |d, env| {
                                d.child(plate(env_label(env), env_style(env).0, true))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                root_plate(mark_text())
                                    .debug_selector(|| "files-root-mark".into())
                                    // Off, with copies that wait: the mark doesn't claim more.
                                    .when(!on, |d| d.opacity(0.5)),
                            )
                            .child(div().flex_1())
                            .when(on, |d| {
                                d.child(
                                    text_button(
                                        "files-root-end",
                                        tr!(button, ctx = "files as root", "End"),
                                        false,
                                    )
                                    .debug_selector(|| "files-root-end".into())
                                    .tooltip(tip(
                                        tr!("Ends Files as root. Unchanged copies on this computer are deleted; changed ones wait for you."),
                                        &[],
                                    ))
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.root_end(tr!("Files as root ended.").into(), cx)
                                    })),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn root_toolbar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ready = self.conn == Conn::Ready;
        let can_up = ready && !self.list.path.is_empty() && self.list.path != "/";
        let blocked = self.edit_blocked(cx);
        let edit_ok = blocked.is_none();
        div()
            .h(px(BAR_H))
            .flex_none()
            .px(px(6.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .child(
                tool_button("files-up", "arrow-up", can_up, false)
                    .tooltip(tip(tr!("Up one folder"), keys::PARENT_CAPS))
                    .when(can_up, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.go_up(cx);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                tool_button("files-refresh", "refresh", ready, false)
                    .tooltip(tip(
                        tr!(ctx = "files toolbar", "Refresh"),
                        keys::REFRESH_CAPS,
                    ))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.refresh(cx);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                tool_button("files-edit", "file", edit_ok, false)
                    .tooltip(tip(
                        match blocked {
                            Some(why) => tr!("Edit in local editor: {why}", why = why),
                            None => {
                                tr!("Edit in local editor: saving there offers to upload it back")
                                    .into()
                            }
                        },
                        &["F4"],
                    ))
                    .when(edit_ok, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.edit_selected(cx);
                        }))
                    }),
            )
            .child(div().flex_1())
            .child(
                tool_button(
                    "files-hidden",
                    if self.list.show_hidden {
                        "eye"
                    } else {
                        "eye-off"
                    },
                    true,
                    self.list.show_hidden,
                )
                .tooltip(tip(
                    if self.list.show_hidden {
                        tr!(ctx = "toolbar", "Hide hidden files")
                    } else {
                        tr!(ctx = "toolbar", "Show hidden files")
                    },
                    keys::TOGGLE_HIDDEN_CAPS,
                ))
                .on_click(cx.listener(|p, _, _, cx| {
                    p.list.toggle_hidden();
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    /// Instead of the list, while it starts and after it ended with copies that wait.
    pub(super) fn root_body(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let body = match &self.conn {
            Conn::Starting | Conn::Waiting => Self::state_message(
                "lock",
                color::WARN,
                tr!("Starting sudo").into(),
                vec![(
                    tr!("If it asks for a password, answer in the terminal pane.").into(),
                    false,
                )],
            ),
            Conn::Unavailable(why) => {
                let (changed, stuck) = {
                    let f = self.fc.read(cx);
                    (f.edits.items.len(), f.edits.stuck())
                };
                let mut lines = vec![(why.clone(), false)];
                if changed > 0 {
                    lines.push((
                        trn!(
                            safety,
                            n = changed,
                            one = "{n} changed copy wasn't saved on the server. Start Files as root again to upload it, or stop tracking it to delete it.",
                            other = "{n} changed copies weren't saved on the server. Start Files as root again to upload them, or stop tracking them to delete them."
                        ),
                        false,
                    ));
                }
                for name in &stuck {
                    lines.push((
                        tr!(
                            safety,
                            "The copy of \u{201c}{name}\u{201d} is still on this computer and couldn't be deleted. Close the editor that has it open.",
                            name = display_name(name)
                        ),
                        false,
                    ));
                }
                Self::state_message(
                    "lock",
                    color::TEXT_TERTIARY,
                    tr!("Files as root is off").into(),
                    lines,
                )
                .child(
                    div()
                        .pt(px(8.0))
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap(px(8.0))
                        .when(changed > 0, |d| {
                            d.child(
                                text_button(
                                    "files-root-again",
                                    tr!(button, "Files as root again\u{2026}"),
                                    false,
                                )
                                .debug_selector(|| "files-root-again".into())
                                .on_click(cx.listener(
                                    |p, _, window, cx| {
                                        window.focus(&p.list_focus, cx);
                                        p.ask_root_again(cx)
                                    },
                                )),
                            )
                        })
                        .when(!stuck.is_empty(), |d| {
                            d.child(
                                text_button("files-root-delete", tr!(button, "Delete now"), false)
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.delete_stuck(cx))
                                    })),
                            )
                        }),
                )
            }
            _ => return None,
        };
        Some(body.into_any_element())
    }
}

/// The plate of Files as root: the word on an inverted plate, like ADMIN's, with a red edge.
pub(crate) fn root_plate(text: String) -> gpui::Div {
    div()
        .h(px(18.0))
        .px(px(5.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .border_1()
        .border_color(c(color::ERROR))
        .text_size(px(size::TAG))
        .font_family(theme::UI_FONT)
        .font_weight(FontWeight::BOLD)
        .bg(c(color::TEXT))
        .text_color(c(color::APP))
        .child(text)
}
