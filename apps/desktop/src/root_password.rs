//! "Send root password" (AUTO-107): the button beside the question of `su -` or `sudo -i`.
//!
//! When there is a question, and whether it is still the one that was pressed for, is decided in
//! [`myxterm_sshterm::root_step`]. Here are the conditions of the app, the button and the one place that sends.
//!
//! - The built-in engine only, to a host whose key was known before this connection and is one of the keys the password was
//!   chosen for.
//! - The user opened this one session, or has pressed the mouse in the pane.
//! - Nothing in the output path sends: it only shows and hides the button. [`TerminalView::press_root`] has two callers,
//!   the button and the named action, and a test holds that.

use super::*;
use myxterm_sshterm::root_step::{How, Mark, Moment, Outcome, Press, Pressed, RootStep, Why};
use myxterm_terminal::Shown;
use std::time::Duration;

/// The administrator policy's id: locked = no root password is offered, chosen or released.
pub(crate) const POLICY: &str = "root_password";

/// How long what comes back is watched for the password itself.
const ECHO: Duration = Duration::from_secs(2);

pub(crate) fn allowed() -> bool {
    crate::workspace::settings_page::Policy::current()
        .lock_of(POLICY)
        .is_none()
}

/// What a new connection of `t` runs so that its question can be told from others. `None`: no password is offered.
pub(crate) fn mark_for(t: &crate::connect::SshTarget, unattended: bool) -> Option<(How, Mark)> {
    let chosen = t.options.root_password.as_ref()?;
    if unattended || chosen.unsure || t.container.is_some() || t.files.is_some() || !t.is_builtin()
    {
        return None;
    }
    let how = How::of(t.remote_command()?)?;
    if !allowed() {
        return None;
    }
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).ok()?;
    Some((how, Mark::new(random)))
}

#[derive(Default)]
pub(super) struct Root {
    /// The session of the pane this is about ([`TerminalView::sessions`]).
    of: u64,
    step: Option<RootStep>,
    /// The user opened this one session, or pressed the mouse in the pane since.
    by_hand: bool,
    /// Looks again when the output has been quiet for a moment, or the offer is over.
    look: Option<Task<()>>,
    /// The vault is being asked.
    ask: Option<Task<()>>,
}

impl TerminalView {
    /// The user opened this session, and only this one.
    pub(crate) fn opened_by_hand(&mut self, cx: &mut Context<Self>) {
        self.root_fresh();
        self.root.by_hand = true;
        self.root_follow(cx);
    }

    /// A mouse press in the terminal says that somebody is here.
    pub(super) fn root_pressed_in_pane(&mut self, cx: &mut Context<Self>) {
        self.root_fresh();
        if !std::mem::replace(&mut self.root.by_hand, true) {
            self.root_follow(cx);
        }
    }

    /// Nothing of an earlier connection of the pane counts for this one.
    fn root_fresh(&mut self) {
        if self.root.of != self.sessions {
            self.root = Root {
                of: self.sessions,
                ..Root::default()
            };
        }
    }

    fn root_target(&self) -> Option<(&crate::connect::SshTarget, How, &Mark)> {
        let Identity::Ssh(t) = &self.identity else {
            return None;
        };
        let (how, mark) = t.root.as_ref()?;
        Some((t, *how, mark))
    }

    /// The login's name on the server.
    fn root_login(t: &crate::connect::SshTarget) -> Option<String> {
        t.user.clone().or_else(crate::connect::local_user)
    }

    /// Whether the host at the other end is one the password was chosen for.
    fn root_host_is_right(&self, cx: &App) -> bool {
        if self.trust(cx) != crate::strip_trust::Trust::Verified {
            return false;
        }
        let Some((t, ..)) = self.root_target() else {
            return false;
        };
        let Some(chosen) = &t.options.root_password else {
            return false;
        };
        self.vouching()
            .and_then(|a| a.read(cx).connected().and_then(|c| c.hops.last()))
            .is_some_and(|h| chosen.keys.contains(&h.fingerprint))
    }

    fn root_moment(&self) -> Moment {
        Moment {
            connection: self.sessions,
            output: self.session.received(),
            inputs: self.session.inputs(),
            question: self.session.question(),
            on_screen: self.output_watch == OutputWatch::Off,
        }
    }

    /// There was output, or something else has changed: follows it and says when to look. Costs a comparison in every pane
    /// that has no such password.
    pub(crate) fn root_follow(&mut self, cx: &mut Context<Self>) {
        if self.root_target().is_none() || self.exited {
            return;
        }
        self.root_fresh();
        let now = cx.background_executor().now();
        if self.root.step.is_none() {
            if !self.root.by_hand || !self.root_host_is_right(cx) {
                return;
            }
            let Some((t, how, mark)) = self.root_target() else {
                return;
            };
            let user = Self::root_login(t).unwrap_or_default();
            let step = RootStep::new(how, mark.clone(), &user, now);
            if step.is_none() {
                return;
            }
            self.root.step = step;
        }
        let (output, inputs) = (self.session.received(), self.session.inputs());
        if let Some(step) = &mut self.root.step {
            let before = step.offered();
            step.follow(output, inputs, now);
            if step.offered() != before {
                cx.notify();
            }
        }
        self.root_arm(cx);
    }

    /// One timer at most, and none once nothing can change any more.
    fn root_arm(&mut self, cx: &mut Context<Self>) {
        let at = self.root.step.as_ref().and_then(|s| s.look_at());
        self.root.look = at.map(|at| {
            let wait = at.saturating_duration_since(cx.background_executor().now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |v, cx| v.root_look(cx));
            })
        });
    }

    fn root_look(&mut self, cx: &mut Context<Self>) {
        let (m, now) = (self.root_moment(), cx.background_executor().now());
        let right = self.root_host_is_right(cx);
        let Some(step) = &mut self.root.step else {
            return;
        };
        if let Some(out) = step.outcome(&m, now) {
            self.root_came_out(out, cx);
        } else if right {
            step.look(&m, now);
        }
        cx.notify();
        // The pane isn't on screen, or the question isn't there yet: output, or showing the pane, looks again.
        let waits = self.root.step.as_ref().is_some_and(|s| {
            s.offered().is_some() || s.why_not().is_some() && s.look_at().is_some()
        });
        if waits {
            self.root_arm(cx);
        } else {
            self.root.look = None;
        }
    }

    /// The connection ended.
    pub(super) fn root_ended(&mut self, cx: &mut Context<Self>) {
        let status = self.session.exit_status();
        self.root.look = None;
        self.root.ask = None;
        let out =
            (self.root.step.as_mut()).and_then(|s| s.ended(status, cx.background_executor().now()));
        if let Some(out) = out {
            self.root_came_out(out, cx);
        }
    }

    fn root_came_out(&mut self, out: Outcome, cx: &mut Context<Self>) {
        if out == Outcome::Worked {
            self.root_unsure(false, cx);
            return;
        }
        self.break_note = Some(StripNote::new(
            match out {
                Outcome::Refused => myxterm_l10n::tr!(
                    safety,
                    "The server refused the saved root password. It isn't offered again until you say so in the session."
                ),
                _ => myxterm_l10n::tr!(
                    safety,
                    "Whether the saved root password was right isn't known. It isn't offered again until you say so in the session."
                ),
            },
            true,
        ));
        cx.notify();
    }

    /// The saved session remembers that it was sent, and forgets it when it worked.
    fn root_unsure(&self, unsure: bool, cx: &mut Context<Self>) {
        let (Some(session), Some((t, ..))) = (self.link.session(), self.root_target()) else {
            return;
        };
        if let Some(chosen) = &t.options.root_password {
            cx.emit(TerminalEvent::RootPasswordSent {
                session: session.to_string(),
                credential: chosen.credential.clone(),
                unsure,
            });
        }
    }

    /// Every lock of the pane that keeps a saved password from being sent, for this one and "Send saved password".
    pub(super) fn secret_locked_out(&mut self, cx: &mut Context<Self>) -> bool {
        // APP-110: nothing that is pressed or comes late gives a password out behind the lock.
        if self.exited || crate::workspace::app_lock::locked() {
            return true;
        }
        if self.slow.is_some() {
            self.break_note = Some(slow_paste::busy_note());
            cx.notify();
            return true;
        }
        self.locked_out(cx)
    }

    /// The named action: the keyboard's way to the button.
    pub(super) fn send_root_password(
        &mut self,
        _: &SendRootPassword,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::held_key::shortcut_repeats(cx) {
            self.press_root(cx);
        }
    }

    /// One press: one release of the chosen password, for exactly this host, and only while the question stands there as it
    /// stood at the press.
    fn press_root(&mut self, cx: &mut Context<Self>) {
        if self.root.ask.is_some() || self.root.step.is_none() || self.secret_locked_out(cx) {
            return;
        }
        if !allowed() || !self.root_host_is_right(cx) {
            return;
        }
        let (m, now, prod) = (
            self.root_moment(),
            cx.background_executor().now(),
            self.link.prod(),
        );
        let Some(step) = &mut self.root.step else {
            return;
        };
        let pressed = match step.press(prod, &m, now) {
            Press::Go(p) => p,
            Press::No | Press::Again => return cx.notify(),
        };
        let how = step.how();
        let Some((t, ..)) = self.root_target() else {
            return;
        };
        let (Some(chosen), Some(login)) = (t.options.root_password.clone(), Self::root_login(t))
        else {
            return;
        };
        let host = t.host.clone();
        let user = match how {
            How::Su => "root".to_string(),
            How::Sudo => login,
        };
        let still = (self.link.session())
            .and_then(|id| crate::place::still_root(id, t, &chosen.credential));
        let Some(still) = still else {
            self.break_note = Some(StripNote::new(
                myxterm_l10n::tr!("Not sent: the session changed meanwhile"),
                true,
            ));
            return cx.notify();
        };
        let read = cx.background_executor().spawn(async move {
            crate::ssh_tab::release_to(
                &chosen.credential,
                &still,
                &myxterm_vault::Destination {
                    user: Some(&user),
                    host: &host,
                    encrypted: true,
                    prod,
                    exact_scope: true,
                    // The user's own press, each time.
                    confirmed: true,
                    in_band: true,
                },
            )
            .map(|r| r.secret)
        });
        self.root.ask = Some(cx.spawn(async move |this, cx| {
            let got = read.await;
            let _ = this.update(cx, |v, cx| v.root_answer(got, &pressed, prod, cx));
        }));
        cx.notify();
    }

    /// The vault has answered. All that held at the press has to hold now.
    fn root_answer(
        &mut self,
        got: Result<myxterm_vault::Secret, impl std::fmt::Display>,
        pressed: &Pressed,
        prod: bool,
        cx: &mut Context<Self>,
    ) {
        self.root.ask = None;
        let secret = match got {
            Ok(s) => s,
            Err(e) => {
                self.break_note = Some(StripNote::new(
                    myxterm_l10n::tr!("Saved password not sent: {e}", e = e),
                    true,
                ));
                return cx.notify();
            }
        };
        if self.secret_locked_out(cx) {
            return;
        }
        let right = allowed() && self.root_host_is_right(cx) && self.link.prod() == prod;
        let m = self.root_moment();
        let still = right
            && (self.root.step.as_mut())
                .is_some_and(|s| s.still(pressed, &m, cx.background_executor().now()));
        if !still {
            self.break_note = Some(StripNote::new(
                myxterm_l10n::tr!("Not sent: the question has changed meanwhile"),
                true,
            ));
            return cx.notify();
        }
        // Noted first: if the connection ends now, nobody knows whether it was right.
        self.root_unsure(true, cx);
        self.line_buf.poison();
        self.alone_line = false;
        if self.session.write_secret(secret.expose(), Some(ECHO)) {
            // Its own write is no typing of a person.
            let (o, i) = (self.session.received(), self.session.inputs());
            if let Some(step) = &mut self.root.step {
                step.follow(o, i, cx.background_executor().now());
            }
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ECHO).await;
                let _ = this.update(cx, |v, cx| v.root_echo_over(cx));
            })
            .detach();
            self.break_note = Some(StripNote::new(
                myxterm_l10n::tr!("Sent the saved root password"),
                false,
            ));
        } else {
            self.root_unsure(false, cx);
            self.break_note = Some(StripNote::new(
                myxterm_l10n::tr!("Not sent: the pane takes no input now"),
                true,
            ));
        }
        self.root_arm(cx);
        cx.notify();
    }

    fn root_echo_over(&mut self, cx: &mut Context<Self>) {
        let text = match self.session.secret_shown() {
            Shown::No => return,
            Shown::Blanked => myxterm_l10n::tr!(
                safety,
                "The server showed the password in the terminal. It was blanked here; change it if others could see it."
            ),
            Shown::MaybeLogged => myxterm_l10n::tr!(
                safety,
                "The server showed the password in the terminal. It was blanked on the screen, but a session log may have it: change the password."
            ),
        };
        self.break_note = Some(StripNote::new(text, true));
        cx.notify();
    }

    /// The end of the row that names the command: the button, or why there is none. The row is there from the start, so
    /// nothing moves.
    pub(super) fn root_row(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.root_target()?;
        if self.exited || self.root.of != self.sessions {
            return None;
        }
        let words = |text: &'static str| {
            div()
                .flex_none()
                .text_color(c(color::TEXT_TERTIARY))
                .debug_selector(|| "root-why".into())
                .child(text)
                .into_any_element()
        };
        let Some(step) = &self.root.step else {
            // The built-in engine says in the strip why a host counts as new; only the pane's own rule is said here.
            return (!self.root.by_hand && self.root_host_is_right(cx)).then(|| {
                words(myxterm_l10n::tr!(
                    "Click in the terminal to use the saved root password"
                ))
            });
        };
        if let Some(armed) = step.offered() {
            let tip = myxterm_l10n::tr!(
                safety,
                "Types the saved password into this question, once. Never sent by itself. A server that somebody else controls can imitate the question."
            );
            let label = if armed {
                myxterm_l10n::tr!(
                    safety,
                    "PROD: send the root password to {host}?",
                    host = mi_host(&self.identity.default_title())
                )
            } else {
                myxterm_l10n::tr!(safety, "Send root password").to_string()
            };
            return Some(
                crate::workspace::focusable_flat(
                    div().id("root-send").debug_selector(|| "root-send".into()),
                )
                .flex_none()
                .h(px(20.0))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .border_1()
                .border_color(c(if armed { color::PROD } else { color::BORDER }))
                .hover(|s| s.bg(c(color::HOVER)))
                .text_size(px(11.0))
                .text_color(c(color::TEXT))
                .tooltip(crate::files_panel::tip(
                    tip,
                    crate::keybinds::caps("send-root-password"),
                ))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.press_root(cx);
                    // Armed on PROD: the second press is on the same button.
                    if this.root.step.as_ref().and_then(|s| s.offered()) != Some(true) {
                        window.focus(&this.focus, cx);
                    }
                }))
                .child(crate::assets::icon("key", 11.0, color::TEXT_SECONDARY))
                .child(label)
                .into_any_element(),
            );
        }
        step.why_not().and_then(|w| {
            Some(words(match w {
                Why::Sent => return None,
                Why::Typed => myxterm_l10n::tr!("Saved root password not offered: you typed"),
                Why::NoQuestion => {
                    myxterm_l10n::tr!("Saved root password not offered: no known question came")
                }
                Why::TooLate => {
                    myxterm_l10n::tr!("Saved root password not offered: the question is too old")
                }
            }))
        })
    }
}

#[cfg(test)]
#[path = "root_password_tests.rs"]
mod tests;
