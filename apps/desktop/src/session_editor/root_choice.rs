//! "Send the root password with a button" (AUTO-107): which saved password a session that becomes root may offer.
//!
//! A password may be typed into a terminal only after one question here, about one password and one host. The answer is kept
//! with the password in the OS store, where neither the sessions file nor an import can set it.

use super::*;
use crate::terminal_view::root_password::allowed;
use myxterm_sessions::RootPassword;
use myxterm_sshterm::root_step::How;

/// What the form shows of it, for the Tab order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RootShape {
    /// Nothing to press: the session doesn't become root, or an administrator has turned it off.
    #[default]
    Hidden,
    /// The system's ssh: only the way to the built-in engine.
    Engine,
    Pick,
    /// The question about the password that was picked.
    Asking,
    /// It was sent and nobody knows whether it was right.
    Unsure,
}

#[derive(Default)]
pub(super) struct RootChoice {
    pub chosen: Option<RootPassword>,
    /// The host and port `chosen` was chosen for.
    place: (String, u16),
    /// Picked, and not yet allowed.
    pub asked: Option<String>,
    busy: bool,
    note: Option<(String, bool)>,
}

impl RootChoice {
    pub(super) fn of(e: Option<&Entry>) -> RootChoice {
        RootChoice {
            chosen: e.and_then(|e| e.ssh.root_password.clone()),
            place: e.map_or_else(Default::default, |e| {
                (e.host.trim().to_string(), e.port.unwrap_or(22))
            }),
            ..RootChoice::default()
        }
    }
}

impl SessionEditor {
    fn root_how(&self, cx: &App) -> Option<How> {
        if self.kind != Kind::Ssh {
            return None;
        }
        How::of(self.remote_cmd.read(cx).text().trim())
    }

    /// The host and port as they are in the form.
    fn root_place(&self, cx: &App) -> (String, u16) {
        (
            self.text(&self.host, cx).trim().to_string(),
            self.text(&self.port, cx).trim().parse().unwrap_or(22),
        )
    }

    pub(super) fn root_shape(&self, cx: &App) -> RootShape {
        if self.root_how(cx).is_none() || !allowed() {
            RootShape::Hidden
        } else if self.engine != Engine::Builtin {
            RootShape::Engine
        } else if self.root.asked.is_some() {
            RootShape::Asking
        } else if self.root.chosen.as_ref().is_some_and(|r| r.unsure) {
            RootShape::Unsure
        } else {
            RootShape::Pick
        }
    }

    /// What is saved. A password chosen for another host isn't carried over in silence.
    pub(super) fn root_saved(&self, cx: &App) -> Result<Option<RootPassword>, String> {
        let Some(chosen) = &self.root.chosen else {
            return Ok(None);
        };
        if self.root_how(cx).is_none() {
            return Ok(None);
        }
        if self.root_place(cx) != self.root.place {
            return Err(tr!(
                "the root password was chosen for another host or port: choose it again, or choose none"
            )
            .into());
        }
        Ok(Some(chosen.clone()))
    }

    /// The label of a saved login.
    fn root_label(&self, id: &str) -> String {
        (self.credentials.iter().find(|(i, _)| i == id)).map_or_else(
            || tr!("(not a saved login)").to_string(),
            |(_, l)| l.clone(),
        )
    }

    pub(super) fn pick_root(&mut self, id: Option<String>) {
        self.error = None;
        self.root.note = None;
        self.root.asked = id;
        if self.root.asked.is_none() {
            self.root.chosen = None;
        }
    }

    /// The answer yes: the password gets its switch in the OS store, then the session names it.
    fn allow_root(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.root.asked.clone().filter(|_| !self.root.busy) else {
            return;
        };
        let place = self.root_place(cx);
        let keys = crate::one_time_codes::known_keys(&place.0, place.1);
        if keys.is_empty() {
            self.root.note = Some((
                tr!(
                    "MyXterm doesn't know this server's key yet. Connect once, check the key, then choose the password."
                )
                .into(),
                true,
            ));
            return cx.notify();
        }
        self.root.busy = true;
        self.root.note = None;
        let credential = id.clone();
        let job = crate::vault_io::spawn(move || {
            let _one = crate::vault_io::write_lock();
            let mut store = crate::credentials_view::open_store()?;
            let mut c = store.details(&id).map_err(|e| e.to_string())?;
            if !c.in_band {
                c.in_band = true;
                store.update(&id, c).map_err(|e| e.to_string())?;
            }
            Ok::<_, String>(())
        });
        cx.spawn(async move |this, cx| {
            let done = job
                .await
                .unwrap_or_else(|_| Err(crate::vault_io::lost().into()));
            let _ = this.update(cx, |e, cx| {
                e.root.busy = false;
                // Another one was picked, or none, or the host was changed meanwhile.
                let same =
                    e.root.asked.as_deref() == Some(&*credential) && e.root_place(cx) == place;
                match done {
                    Ok(()) if same => {
                        e.root.asked = None;
                        e.root.place = place;
                        e.root.chosen = Some(RootPassword {
                            credential,
                            keys,
                            unsure: false,
                        });
                    }
                    Ok(()) => {}
                    Err(why) => {
                        e.root.note = Some((
                            tr!("This password can't be used here: {why}", why = why),
                            true,
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn root_button(
        &self,
        which: Button,
        id: &'static str,
        icon: &'static str,
        label: &'static str,
        act: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.stop(which.into(), Workspace::button(id, icon, label, false), cx)
            .h(px(26.0))
            .on_click(cx.listener(move |t, _, _, cx| {
                act(t, cx);
                cx.notify();
            }))
    }

    /// Under "Become root after sign-in".
    pub(super) fn root_choice(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let how = self.root_how(cx)?;
        let line = |text: String, warn: bool| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                }))
                .child(text)
        };
        let g = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pl(px(162.0))
            .child(Self::label(match how {
                How::Su => tr!("Root password for the button"),
                How::Sudo => tr!("Your password for the button"),
            }));
        if !allowed() {
            return Some(g.child(line(tr!("Turned off by your administrator.").into(), false)));
        }
        let shape = self.root_shape(cx);
        if shape == RootShape::Engine {
            return Some(
                g.child(line(
                    tr!("Only with the built-in SSH engine: with the system's ssh, MyXterm can't make sure that the question comes from the right server.").into(),
                    false,
                ))
                .child(div().flex().child(self.root_button(
                    Button::RootEngine,
                    "root-engine",
                    "check",
                    tr!("Switch this session to the built-in engine"),
                    |t, _| t.engine = Engine::Builtin,
                    cx,
                ))),
            );
        }
        let mut g = g.child(self.login_button(Button::RootCred, cx));
        if let Some(id) = &self.root.asked {
            let host = self.root_place(cx).0;
            g = g
                .child(line(
                    tr!(
                        safety,
                        "MyXterm shows a button beside the password question of this session. It types \u{201c}{label}\u{201d} into the terminal of {host}, once for each press and never by itself. Whoever controls your account on that server can imitate the question and gets the password, just as when you type it. Allow it for this password?",
                        label = self.root_label(id),
                        host = host
                    ),
                    true,
                ))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.root_button(
                            Button::RootAllow,
                            "root-allow",
                            "check",
                            tr!(button, "Allow"),
                            |t, cx| t.allow_root(cx),
                            cx,
                        ))
                        .child(self.root_button(
                            Button::RootDeny,
                            "root-deny",
                            "close",
                            tr!(button, "Don't allow"),
                            |t, _| (t.root.asked, t.root.note) = (None, None),
                            cx,
                        )),
                );
        } else if shape == RootShape::Unsure {
            g = g
                .child(line(
                    tr!(
                        safety,
                        "It was sent, and the server refused it or the connection ended before that was known. The button stays away until you say that the password is right: wrong ones can lock the account."
                    )
                    .into(),
                    true,
                ))
                .child(div().flex().child(self.root_button(
                    Button::RootAgain,
                    "root-again",
                    "check",
                    tr!("The password is right: offer it again"),
                    |t, _| {
                        if let Some(r) = &mut t.root.chosen {
                            r.unsure = false;
                        }
                    },
                    cx,
                )));
        } else {
            g = g.child(line(
                match how {
                    How::Su => tr!("With a password chosen, a button beside su's question types it once you press it. The login has to name this host and be root's."),
                    How::Sudo => tr!("With a password chosen, a button beside sudo's question types it once you press it. The login has to name this host and your user name on it."),
                }
                .into(),
                false,
            ));
        }
        if let Some((text, warn)) = &self.root.note {
            g = g.child(line(text.clone(), *warn));
        }
        Some(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn open<'a>(
        cx: &'a mut TestAppContext,
        e: &Entry,
    ) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.run_until_parked();
        (ed, cx)
    }

    fn saved() -> Entry {
        let mut e = myxterm_sessions::entry("web", "web-1.example", Some("ops"), None);
        e.kind = Kind::Ssh;
        e.ssh.engine = Some(Engine::Builtin);
        e.ssh.remote_command = Some("su -".into());
        e.ssh.root_password = Some(RootPassword {
            credential: "c-1".into(),
            keys: vec!["SHA256:x".into()],
            unsure: true,
        });
        e
    }

    /// Opening and saving a session changes nothing of it; another host isn't given the password; without `su` there is
    /// none; and an unknown result is taken back only by the button.
    #[gpui::test]
    fn the_choice_stays_with_its_host(cx: &mut TestAppContext) {
        let e = saved();
        let (ed, cx) = open(cx, &e);
        let now = |cx: &mut VisualTestContext| ed.read_with(cx, |e, cx| e.root_saved(cx));
        assert_eq!(now(cx), Ok(e.ssh.root_password.clone()));
        assert_eq!(
            ed.read_with(cx, |e, cx| e.root_shape(cx)),
            RootShape::Unsure
        );
        let host = ed.read_with(cx, |e, _| e.host.clone());
        host.update(cx, |t, cx| t.set_text("web-2.example", cx));
        assert!(now(cx).is_err());
        host.update(cx, |t, cx| t.set_text("web-1.example", cx));
        let command = ed.read_with(cx, |e, _| e.remote_cmd.clone());
        command.update(cx, |t, cx| t.set_text("tmux", cx));
        assert_eq!(now(cx), Ok(None));
        assert_eq!(
            ed.read_with(cx, |e, cx| e.root_shape(cx)),
            RootShape::Hidden
        );
    }

    /// A pick alone gives nothing: the session keeps what it had until the question is answered and the store has taken it.
    #[gpui::test]
    fn a_pick_is_only_a_question(cx: &mut TestAppContext) {
        let mut e = saved();
        e.ssh.root_password = None;
        let (ed, cx) = open(cx, &e);
        ed.update(cx, |e, _| e.pick_root(Some("c-2".into())));
        let (saved, shape) = ed.read_with(cx, |e, cx| (e.root_saved(cx), e.root_shape(cx)));
        assert_eq!((saved, shape), (Ok(None), RootShape::Asking));
        // The host's key isn't known: nothing is allowed, and the store isn't asked.
        ed.update(cx, |e, cx| e.allow_root(cx));
        let (busy, said) = ed.read_with(cx, |e, _| (e.root.busy, e.root.note.is_some()));
        assert!(!busy && said);
    }
}
