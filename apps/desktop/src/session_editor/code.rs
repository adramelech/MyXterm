//! "One-time code" under "Sign in with" (OTP-001): the only place a code is bound to a host (OTP_STORE_R1 M5). It shows
//! the user, host, port and the host's keys before anything is stored. It belongs to that destination, not to the
//! session record: it is stored at once, not with Save.

use super::*;
use crate::one_time_codes as codes;
use crate::workspace::ButtonKind;
use myxterm_vault::otp::OtpRow;

pub(super) type To = (String, String, u16);

/// The open "Set up" fields.
pub(super) struct Setup {
    pub(super) key: Entity<SecureInput>,
    to: To,
    prints: Vec<String>,
}

#[derive(Default)]
pub(super) struct CodeRow {
    rows: Vec<OtpRow>,
    pub(super) setup: Option<Setup>,
    /// The code whose Remove was pressed once; another host or user in the form isn't armed by it.
    armed: Option<String>,
    busy: Option<String>,
    notice: Option<(String, bool)>,
    _task: Option<Task<()>>,
}

impl CodeRow {
    pub(super) fn load() -> CodeRow {
        CodeRow {
            rows: codes::rows(),
            ..CodeRow::default()
        }
    }

    fn find(&self, (user, host, port): &To) -> Option<&OtpRow> {
        self.rows.iter().find(|r| r.is_for(user, host, *port))
    }
}

/// What the Tab order needs: (the row's button shows, Remove shows, the fields are open).
pub(super) type CodeShape = (bool, bool, bool);

impl SessionEditor {
    /// Whom this session signs in as, as the connection would: Username, else the credential's name, else this
    /// computer's user. `None` without a host or with a port that isn't one.
    fn code_to(&self, cx: &App) -> Option<To> {
        let host = self.text(&self.host, cx).trim().to_string();
        let port = self.text(&self.port, cx);
        let port = match port.trim() {
            "" => 22,
            p => p.parse().ok().filter(|p| *p != 0)?,
        };
        let user = Some(self.text(&self.user, cx).trim().to_string())
            .filter(|u| !u.is_empty())
            .or_else(|| {
                (self.credential.clone())
                    .or_else(|| self.login_from_folder(cx))
                    .as_deref()
                    .and_then(crate::vault_io::cached)
                    .and_then(|c| c.username)
            })
            .or_else(connect::local_user)?;
        (!host.is_empty()).then_some((user, host, port))
    }

    /// Where the row makes sense: SSH that may use something stored.
    fn code_offered(&self) -> bool {
        self.kind == Kind::Ssh && !self.ask_sign_in && codes::allowed()
    }

    pub(super) fn code_shape(&self, cx: &App) -> CodeShape {
        if !self.code_offered() || self.engine != Engine::Builtin {
            return (false, false, false);
        }
        let open = self.code.setup.is_some();
        let to = self.code_to(cx);
        let set = (to.as_ref()).is_some_and(|t| self.code.find(t).is_some());
        (to.is_some() && !open, set && !open, open)
    }

    fn open_code_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.code.armed = None;
        self.code.notice = None;
        let Some(to) = self.code_to(cx) else { return };
        let prints = codes::known_keys(&to.1, to.2);
        if prints.is_empty() {
            self.code.notice = Some((
                tr!(
                    "Connect to {host} once first. The code is bound to the host's key, and this computer doesn't know that key yet.",
                    host = to.1
                ),
                true,
            ));
            return cx.notify();
        }
        self.close_password_change(window, cx);
        let key = cx.new(|cx| SecureInput::new(tr!("setup key or otpauth:// link"), cx));
        window.focus(&key.focus_handle(cx), cx);
        self.code.setup = Some(Setup { key, to, prints });
        cx.notify();
    }

    pub(super) fn close_code_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.code.setup.take() {
            s.key.update(cx, |k, cx| k.clear(cx));
            if let Some(h) = self.stop_handle(Button::CodeSet.into(), cx) {
                window.focus(&h, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn save_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.code.busy.is_some() {
            return;
        }
        let Some(s) = &self.code.setup else { return };
        if let Some(why) = s.key.read(cx).input_problem() {
            self.code.notice = Some((crate::secure_input::problem_text(why).into(), true));
            return cx.notify();
        }
        // What was shown is what is bound: a host or user changed in the form meanwhile starts over.
        let (to, prints) = (s.to.clone(), s.prints.clone());
        let typed = s.key.update(cx, |k, cx| k.take_zeroizing(cx));
        if self.code_to(cx).as_ref() != Some(&to) {
            self.close_code_setup(window, cx);
            self.code.notice = Some((
                tr!("The host or the user changed meanwhile. Set the code up again.").into(),
                true,
            ));
            return cx.notify();
        }
        let who = format!("{}@{}:{}", to.0, to.1, to.2);
        self.run_code_job(
            tr!(
                "Saving the setup key in the {store}\u{2026}",
                store = crate::credentials_view::store_name()
            ),
            move || codes::bind_blocking(&typed, to, &prints),
            move |this, r, window, cx| match r {
                Ok(()) => {
                    this.close_code_setup(window, cx);
                    this.code.notice = Some((
                        tr!(
                            safety,
                            "Set up for {who}. The sign-in card offers \u{201c}Send code\u{201d}; nothing is sent without that press.",
                            who = who
                        ),
                        false,
                    ));
                }
                Err(e) => this.code.notice = Some((tr!("Not set up: {e}.", e = e), true)),
            },
            window,
            cx,
        );
    }

    fn remove_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.code.busy.is_some() {
            return;
        }
        let Some(id) = (self.code_to(cx)).and_then(|t| self.code.find(&t).map(|r| r.id.clone()))
        else {
            return;
        };
        if self.code.armed.replace(id.clone()).as_ref() != Some(&id) {
            self.code.notice = None;
            return cx.notify();
        }
        self.code.armed = None;
        self.run_code_job(
            tr!("Removing the one-time code\u{2026}").into(),
            move || {
                let _one_at_a_time = crate::vault_io::write_lock();
                codes::remove_locked(&id)
            },
            |this, r, _, _| {
                this.code.notice = Some(match r {
                    Ok(()) => (
                        tr!("The one-time code was removed. Sign-ins ask for it again.").into(),
                        false,
                    ),
                    Err(e) => (tr!("Couldn't remove the one-time code: {e}", e = e), true),
                });
            },
            window,
            cx,
        );
    }

    fn run_code_job(
        &mut self,
        busy: String,
        job: impl FnOnce() -> Result<(), String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<(), String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.code.busy = Some(busy);
        self.code.notice = None;
        self.code._task = Some(crate::password_change::run_job(
            window,
            cx,
            job,
            |v: &mut Self, cx| {
                v.code.busy = Some(crate::vault_io::slow_text(
                    crate::credentials_view::store_name(),
                ));
                cx.notify();
            },
            move |v, result, window, cx| {
                v.code.busy = None;
                v.code._task = None;
                v.code.rows = codes::rows();
                done(v, result, window, cx);
                cx.emit(EditorEvent::CredentialsChanged);
                cx.notify();
            },
        ));
        cx.notify();
    }

    pub(super) fn code_row(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.code_offered() {
            return None;
        }
        let line = |text: String, col: u32| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(col))
                .child(text)
        };
        let col = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pt_1()
            .child(Self::label(tr!("One-time code")));
        if self.engine != Engine::Builtin {
            return Some(col.child(line(
                tr!("MyXterm can fill in codes from an authenticator app only with the built-in SSH engine (Advanced SSH).").into(),
                color::TEXT_TERTIARY,
            )));
        }
        let to = self.code_to(cx)?;
        let set = self.code.find(&to).is_some();
        let mut col = col;
        if let Some(s) = &self.code.setup {
            let who = format!("{}@{}:{}", s.to.0, s.to.1, s.to.2);
            col = col
                .child(line(
                    tr!(
                        safety,
                        "Codes go only to {who}, only to a host with this key, and only when you press \u{201c}Send code\u{201d}:",
                        who = who
                    ),
                    color::TEXT_SECONDARY,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT))
                        .children(s.prints.iter().map(|p| div().child(p.clone())))
                        .debug_selector(|| "code-keys".into()),
                )
                .when(self.code.find(&s.to).is_some(), |d| {
                    d.child(line(
                        tr!(safety, "This binds the code to the keys shown now. If a sign-in said that the host key changed, check these fingerprints with the server's administrator first.").into(),
                        color::WARN,
                    ).debug_selector(|| "code-rebind".into()))
                })
                .child(line(codes::risk_text().into(), color::WARN))
                .when(self.editor_prod(), |d| {
                    d.child(line(
                        tr!(safety, "This is a PROD session. Make sure your organisation allows the second factor on the computer that holds the password.").into(),
                        color::PROD_TEXT,
                    ))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(300.0)).child(self.input(Field::CodeKey)))
                        .child(
                            self.stop(
                                Button::CodeSave.into(),
                                Workspace::button(
                                    "code-save",
                                    "lock",
                                    tr!(button, "Save setup key"),
                                    true,
                                ),
                                cx,
                            )
                            .h(px(26.0))
                            .on_click(cx.listener(|t, _, w, cx| t.save_code(w, cx))),
                        )
                        .child(
                            self.stop(
                                Button::CodeCancel.into(),
                                Workspace::button(
                                    "code-cancel",
                                    "close",
                                    tr!(button, ctx = "one-time code", "Cancel"),
                                    false,
                                ),
                                cx,
                            )
                            .h(px(26.0))
                            .on_click(cx.listener(|t, _, w, cx| t.close_code_setup(w, cx))),
                        ),
                );
        } else {
            col = col.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        self.stop(
                            Button::CodeSet.into(),
                            Workspace::button(
                                "code-set",
                                "lock",
                                if set {
                                    tr!(button, "Replace\u{2026}")
                                } else {
                                    tr!("Set up one-time code\u{2026}")
                                },
                                false,
                            ),
                            cx,
                        )
                        .h(px(26.0))
                        .on_click(cx.listener(|t, _, w, cx| t.open_code_setup(w, cx))),
                    )
                    .when(set, |d| {
                        let armed = self.code.armed.is_some()
                            && self.code.armed.as_ref() == self.code.find(&to).map(|r| &r.id);
                        d.child(
                            self.stop(
                                Button::CodeRemove.into(),
                                Workspace::button_kind(
                                    "code-remove",
                                    "close",
                                    if armed {
                                        tr!(button, "Remove? Click again")
                                    } else {
                                        tr!(button, ctx = "one-time code", "Remove")
                                    },
                                    ButtonKind::Secondary,
                                ),
                                cx,
                            )
                            .h(px(26.0))
                            .when(armed, |d| d.text_color(c(color::ERROR)))
                            .on_click(cx.listener(|t, _, w, cx| t.remove_code(w, cx))),
                        )
                    }),
            )
            .child(line(
                if set {
                    tr!("Set up for {user}@{host}. The sign-in card offers \u{201c}Send code\u{201d}.", user = to.0, host = to.1)
                } else {
                    tr!("For servers that ask for a code from an authenticator app: the sign-in card can fill it in when you press a button.").into()
                },
                color::TEXT_TERTIARY,
            ));
        }
        if let Some(b) = &self.code.busy {
            col = col.child(line(b.clone(), color::TEXT_SECONDARY));
        } else if let Some((n, failed)) = &self.code.notice {
            col = col.child(
                line(n.clone(), if *failed { color::WARN } else { color::OK })
                    .id("code-notice")
                    .role(if *failed {
                        gpui::Role::Alert
                    } else {
                        gpui::Role::Status
                    })
                    .aria_label(n.clone()),
            );
        }
        Some(col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    #[test]
    fn a_code_is_bound_to_what_is_shown() {
        crate::workspace::hosts_ui_tests::in_profile_with(
            "session_editor::code::tests::a_code_is_bound_to_what_is_shown_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    fn until(cx: &mut VisualTestContext, what: &str, ok: impl Fn(&mut VisualTestContext) -> bool) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !ok(cx) {
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(10));
            cx.run_until_parked();
        }
    }

    const KEY_LINE: &str = "gate.example ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIO6FPkt8VXsrChbksNDKuA1vtwhIcR3YGP8gzVJV4wGj\n";
    const PRINT: &str = "SHA256:NiA0hX4FuA1FILGUUdNTj+CbJIptbJDLeuSpprRYjUQ";

    #[gpui::test]
    #[ignore = "run by its parent in a throw-away profile"]
    fn a_code_is_bound_to_what_is_shown_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let mut e = myxterm_sessions::entry("gate", "gate.example", Some("ops"), None);
        e.ssh.engine = Some(Engine::Builtin);
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let notice = |cx: &mut VisualTestContext| {
            ed.read_with(cx, |e, _| e.code.notice.clone().unwrap_or_default())
        };
        let open = |cx: &mut VisualTestContext| {
            ed.update_in(cx, |e, window, cx| e.open_code_setup(window, cx));
            cx.run_until_parked();
        };

        // The host's key isn't known: nothing to bind to.
        open(cx);
        assert!(notice(cx).0.contains("once first") && notice(cx).1);
        assert!(ed.read_with(cx, |e, _| e.code.setup.is_none()));

        // The list this edition reads: the App Store edition has one of its own.
        let known = crate::keys_view::known_hosts_path().expect("a path");
        std::fs::create_dir_all(known.parent().expect("folder")).expect("mkdir");
        std::fs::write(known, KEY_LINE).expect("known_hosts");
        open(cx);
        let prints = ed.read_with(cx, |e, _| {
            e.code.setup.as_ref().expect("open").prints.clone()
        });
        assert_eq!(prints, [PRINT], "the key it binds to is on screen");
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        assert!(cx.debug_bounds("code-keys").is_some());

        // A wrong key is refused, and not repeated.
        cx.simulate_input("not a key 1");
        cx.simulate_keystrokes("enter");
        until(cx, "refused", |cx| notice(cx).1);
        assert!(!notice(cx).0.contains("not a key"), "{:?}", notice(cx));

        cx.simulate_input("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        cx.simulate_keystrokes("enter");
        until(cx, "saved", |cx| {
            ed.read_with(cx, |e, _| e.code.setup.is_none() && e.code.busy.is_none())
        });
        assert!(
            notice(cx).0.contains("ops@gate.example:22"),
            "{:?}",
            notice(cx)
        );
        let rows = codes::rows();
        assert!(rows.len() == 1 && rows[0].is_for("ops", "gate.example", 22));

        // Another user of the same host has none; the host in the form changing while the fields are open stores
        // nothing.
        let shape = |cx: &mut VisualTestContext| ed.read_with(cx, |e, cx| e.code_shape(cx));
        assert_eq!(shape(cx), (true, true, false));
        // Replacing says to check the keys first; so does nothing else.
        let warned = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(gpui::point(px(2.0), px(2.0)), None, Modifiers::none());
            cx.debug_bounds("code-rebind").is_some()
        };
        open(cx);
        assert!(warned(cx));
        ed.update_in(cx, |e, window, cx| e.close_code_setup(window, cx));
        cx.run_until_parked();
        let set = |cx: &mut VisualTestContext, user: &str| {
            let user = user.to_string();
            ed.update(cx, |e, cx| {
                let f = e.user.clone();
                f.update(cx, |t, cx| t.set_text(&user, cx));
            });
            cx.run_until_parked();
        };
        set(cx, "root");
        assert_eq!(shape(cx), (true, false, false));
        open(cx);
        set(cx, "admin");
        cx.simulate_input("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        ed.update_in(cx, |e, window, cx| e.save_code(window, cx));
        assert!(notice(cx).0.contains("changed meanwhile"));
        assert_eq!(codes::rows().len(), 1);

        // Removing takes two presses, on the same sign-in.
        set(cx, "ops");
        ed.update_in(cx, |e, window, cx| e.remove_code(window, cx));
        ed.update(cx, |e, _| e.code.armed = Some("otp-another".into()));
        ed.update_in(cx, |e, window, cx| e.remove_code(window, cx));
        assert_eq!(codes::rows().len(), 1);
        ed.update_in(cx, |e, window, cx| e.remove_code(window, cx));
        until(cx, "removed", |cx| {
            ed.read_with(cx, |e, _| e.code.busy.is_none())
        });
        assert!(codes::rows().is_empty());
        assert_eq!(shape(cx), (true, false, false));
    }
}
