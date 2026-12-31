//! Anti-idle in a terminal pane (SSH-115, review THREE_REQUESTS_R1 A1 to A18): the one timer, the look at the screen, the
//! keys and the plate. What may be done and when is in `myxterm_anti_idle`; whether it is on at all in [`crate::anti_idle_yes`].

use super::*;
use myxterm_anti_idle::{
    AntiIdle, Do, End, Keys, Line, Look, MAX_PROMPT, Not, Now, SETTLE, Setting,
};
use myxterm_l10n::tr;
use std::time::{Duration, SystemTime};

/// The plate on the strip.
pub(crate) const TAG: &str = "AWAKE"; // l10n: not-ui a plate: English in every language

/// Both keys go out in one write.
fn bytes(k: Keys) -> &'static [u8] {
    match k {
        Keys::SpaceBackspace => b" \x7f",
        Keys::Enter => b"\r",
    }
}

#[derive(Default)]
pub(super) struct Pane {
    /// `None`: off, or the connection hasn't begun.
    on: Option<On>,
}

struct On {
    it: AntiIdle,
    /// The only timer; none when it ended.
    timer: Option<Task<()>>,
    last: Option<String>,
}

fn why_not(n: Not) -> &'static str {
    match n {
        Not::NoPrompt => tr!(
            ctx = "keeps awake: why it does nothing now",
            "no prompt known yet"
        ),
        Not::PromptChanges => tr!(
            ctx = "keeps awake: why it does nothing now",
            "the prompt changes"
        ),
        Not::NotAtPrompt => tr!(
            ctx = "keeps awake: why it does nothing now",
            "not at the prompt"
        ),
    }
}

fn over(why: End) -> &'static str {
    match why {
        End::Person => tr!("No longer kept awake, until the next connection"),
        End::Nobody => tr!("No longer kept awake: no key of yours for the time you chose"),
        End::LineChanged => {
            tr!("No longer kept awake: the line wasn't the bare prompt again after the keys")
        }
        End::Slept => tr!("No longer kept awake: the computer slept"),
        End::ScreenLocked => tr!("No longer kept awake: the screen was locked"),
        End::AppLocked => tr!("No longer kept awake: MyXterm was locked"),
    }
}

impl TerminalView {
    /// What the saved session says now: at the start, and when sessions or labels change. The same setting changes nothing,
    /// so what was learned and what was stopped stay.
    pub(crate) fn set_anti_idle(&mut self, setting: Option<Setting>, cx: &mut Context<Self>) {
        self.anti_setting = setting;
        if self.anti.on.as_ref().map(|o| o.it.setting()) != setting {
            self.anti_idle_begin(cx);
        }
    }

    /// Each connection starts knowing nothing (A11).
    pub(super) fn anti_idle_begin(&mut self, cx: &mut Context<Self>) {
        self.anti.on = None;
        self.session.alerts().keep_clocks(false);
        let Some(setting) = self
            .anti_setting
            .filter(|_| !self.exited && self.tmux.is_none())
        else {
            return cx.notify();
        };
        self.session.alerts().keep_clocks(true);
        let serial = matches!(self.identity, Identity::Serial { .. });
        let it = AntiIdle::new(setting, serial, cx.background_executor().now());
        let first = it.first();
        self.anti.on = Some(On {
            it,
            timer: None,
            last: None,
        });
        self.anti_idle_in(first, cx);
        cx.notify();
    }

    /// The person's own key or click in this pane (A6).
    #[inline]
    pub(super) fn anti_idle_person(&mut self, cx: &App) {
        if let Some(on) = &mut self.anti.on {
            on.it.person(cx.background_executor().now());
        }
    }

    /// A line of the person was ended with Enter; `screen` is what stood there before it.
    pub(super) fn anti_idle_line(
        &mut self,
        finished: Option<&crate::cmd_history::Finished>,
        screen: Option<&myxterm_terminal::LineBeforeCursor>,
    ) {
        let Some(on) = &mut self.anti.on else { return };
        let behind = finished
            .zip(screen)
            .and_then(|(f, s)| crate::cmd_history::behind(f, s));
        on.it.line(match (behind, screen) {
            (_, Some(s))
                if myxterm_suggest::secret::prompt_is_secret(behind.unwrap_or(&s.text)) =>
            {
                Line::Unread
            }
            (Some(prompt), _) => Line::Behind(prompt),
            (None, Some(s)) => Line::Whole(&s.text),
            (None, None) => Line::Unread,
        });
    }

    fn anti_idle_in(&mut self, after: Duration, cx: &mut Context<Self>) {
        let Some(on) = &mut self.anti.on else { return };
        let asked = (
            cx.background_executor().now(),
            SystemTime::now(),
            myxterm_auto_reconnect::awake(),
        );
        on.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |v, cx| {
                let late = (cx.background_executor().now())
                    .saturating_duration_since(asked.0)
                    .saturating_sub(after);
                let wall = asked.1.elapsed().unwrap_or_default();
                let ran = myxterm_auto_reconnect::awake().saturating_sub(asked.2);
                v.anti_idle_look(myxterm_anti_idle::slept(late, wall, ran), cx);
            });
        }));
    }

    /// Something here isn't finished, so a key would go into it (A3).
    fn anti_idle_pending(&self, cx: &App) -> bool {
        self.line_buf.sure_text() != Some("")
            || self.pending_paste.is_some()
            || self.slow.is_some()
            || self.marked.is_some()
            || self.cut.is_some()
            || self.link_card.is_some()
            || self._saved_task.is_some()
            || !self.type_ahead.is_empty()
            || self.upload_asks()
            || self.session.copy_mode()
            || self.needs_attention(cx)
    }

    /// The timer fired: look at the screen and, in the same turn, press or not (A4).
    fn anti_idle_look(&mut self, slept: bool, cx: &mut Context<Self>) {
        let screen_locked = crate::platform::screen_locked();
        let (open, pending) = (
            !self.exited && self.can_take_input(cx),
            self.anti_idle_pending(cx),
        );
        let screen = self.session.idle_look(MAX_PROMPT * 2);
        let (since_write, since_output) = self.session.alerts().since();
        let now = cx.background_executor().now();
        let Some(on) = &mut self.anti.on else { return };
        let was = on.it.not();
        let step = on.it.look(
            Now {
                now,
                since_write,
                since_output,
                slept,
                screen_locked,
            },
            Look {
                before: screen.before.as_deref(),
                after: screen.after,
                modes: screen.modes,
                open,
                pending,
            },
        );
        let again = match step {
            Do::Wait(d) => {
                if on.it.not() != was {
                    cx.notify();
                }
                d
            }
            Do::Press(keys) => {
                on.last = Some(crate::reconnect::clock_hhmm());
                if !self.session.press_idle(bytes(keys)) {
                    return self.anti_idle_over(End::LineChanged, cx);
                }
                self.anti_idle_on_record();
                cx.notify();
                SETTLE
            }
            Do::Stop(why) => return self.anti_idle_over(why, cx),
        };
        self.anti_idle_in(again, cx);
    }

    /// Over for this connection; the pane says so once.
    pub(crate) fn anti_idle_over(&mut self, why: End, cx: &mut Context<Self>) {
        let Some(on) = &mut self.anti.on else { return };
        on.it.stop(why);
        on.timer = None;
        self.session.alerts().keep_clocks(false);
        self.break_note = Some(StripNote::new(over(why), why != End::Person));
        // The tab's mark goes, too.
        cx.emit(TerminalEvent::TitleChanged);
        cx.notify();
    }

    /// A7: the log says that no person pressed these.
    fn anti_idle_on_record(&self) {
        if let Some(l) = &self.log {
            l.logger.note("anti-idle: MyXterm pressed a key by itself"); // l10n: not-ui written into the log, English as its header
        }
    }

    pub(crate) fn kept_awake(&self) -> bool {
        self.anti.on.as_ref().is_some_and(|o| !o.it.ended())
    }

    /// Why nothing goes just now, for the plate.
    pub(super) fn awake_why(&self) -> Option<&'static str> {
        self.anti.on.as_ref()?.it.not().map(why_not)
    }

    /// The plate; a press ends it for this connection.
    pub(super) fn awake_plate(
        &self,
        why: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let this = cx.entity().downgrade();
        let label = tr!(
            safety,
            "MyXterm presses a key here when nothing happens. Press to stop."
        );
        div()
            .id("strip-awake")
            .debug_selector(|| "strip-awake".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
            .role(gpui::Role::Button)
            .aria_label(label)
            .tooltip(move |window, cx| {
                let text = this.upgrade().and_then(|t| t.read(cx).awake_tip());
                crate::files_panel::tip(text.unwrap_or_default(), &[])(window, cx)
            })
            .on_click(cx.listener(|v, _, window, cx| {
                window.focus(&v.focus, cx);
                v.anti_idle_over(End::Person, cx);
            }))
            .child(crate::workspace::plate(TAG.into(), color::ACCENT, false))
            .when_some(why, |d, why| {
                d.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(crate::strip_fit::mi_why_text(why)),
                )
            })
    }

    /// The prompt is the other side's text: plain, and cut.
    fn awake_tip(&self) -> Option<String> {
        let on = self.anti.on.as_ref()?;
        let mut out = vec![
            tr!(
                safety,
                "MyXterm presses a key here when nothing happens. Press to stop."
            )
            .to_string(),
        ];
        if let Some(p) = on.it.prompt() {
            let p = myxterm_sessionlog::clean_line(p, 60);
            out.push(tr!("Only at this prompt: {prompt}", prompt = p));
        }
        if let Some(at) = &on.last {
            let n = on.it.pressed();
            out.push(myxterm_l10n::trn!(
                n = n,
                one = "Last at {time}, {n} time so far",
                other = "Last at {time}, {n} times so far",
                time = at
            ));
        }
        out.extend(on.it.not().map(|n| why_not(n).to_string()));
        Some(out.join("\n"))
    }
}

#[cfg(test)]
#[path = "anti_idle_tests.rs"]
mod tests;
