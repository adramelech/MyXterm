//! A paste sent slowly (TERM-104): the pane's side of `myxterm_terminal::paced`, its timer and its card.
//!
//! While it runs, the keyboard is held back: a key typed into the middle of a line would end up inside that line on the
//! device, and stopping at any stray key would leave half a configuration there. Esc and Ctrl+C stop it, and send
//! nothing themselves. Only when a line was taken and its program asks for something (a pager, a yes/no question) do
//! keys go through: the paste then goes on by itself when the prompt is back.

use super::*;
use myxterm_sessions::terminal::{PASTE_BLOCK_MAX, PASTE_PAUSE_MAX, PasteWait, TerminalOptions};
use myxterm_terminal::paced::{Next, Pace, Paced, Stuck, Wait};

/// The queue to the device is full: asked again after this.
const AGAIN: std::time::Duration = std::time::Duration::from_millis(20);

pub(super) struct SlowPaste {
    paced: Paced,
    _timer: Option<Task<()>>,
    /// What the card shows: the lines sent and what is overdue.
    shown: (usize, Option<Stuck>),
    /// A key was held back, so the card says that.
    held: bool,
    /// Something from the other panes didn't fit any more.
    full: bool,
}

/// Said instead of a second paste, a BREAK or a password while a paste runs.
pub(super) fn busy_note() -> StripNote {
    let text = myxterm_l10n::tr!("Not sent: a paste is still running here (Esc stops it)");
    StripNote::from((text.to_string(), true))
}

fn pace(o: &TerminalOptions) -> Pace {
    let ms = |v: Option<u32>| {
        std::time::Duration::from_millis(v.unwrap_or(0).min(PASTE_PAUSE_MAX).into())
    };
    Pace {
        line: ms(o.paste_line_ms),
        block: o.paste_block.unwrap_or(0).min(PASTE_BLOCK_MAX) as usize,
        pause: ms(o.paste_block_ms),
        wait: match o.paste_wait {
            PasteWait::Nothing => Wait::Nothing,
            PasteWait::Echo => Wait::Echo,
            PasteWait::Prompt => Wait::Prompt,
        },
    }
}

impl TerminalView {
    /// Every paste goes to the session here: at once, or at the session's own pace. The paste guard has run.
    pub(super) fn paste_now(&mut self, text: &str, cx: &mut Context<Self>) {
        let bracketed = self.session.bracketed_paste();
        if let Some(job) = &mut self.slow {
            // Only from other panes: this pane's own second paste is refused before it gets here.
            job.full |= !job.paced.follow_text(text, bracketed);
            return cx.notify();
        }
        // The whole paste or nothing: half of one would run as other commands.
        if let Some(c) = self.session.cannot_send(text) {
            return self.note_unsent(c, cx);
        }
        let pace = pace(&self.options);
        if !pace.is_on() {
            if !self.tmux_paste(text) {
                self.session.paste(text);
            }
            return;
        }
        let now = cx.background_executor().now();
        self.line_buf.poison();
        self.slow = Some(SlowPaste {
            paced: Paced::new(text, bracketed, pace, now, &self.session),
            _timer: None,
            shown: (0, None),
            held: false,
            full: false,
        });
        // One short line is gone at once and shows no card.
        let Some(first) = self.slow_step(cx) else {
            return;
        };
        let timer = cx.spawn(async move |this, cx| {
            let mut wait = Some(first);
            while let Some(d) = wait {
                cx.background_executor().timer(d).await;
                wait = this.update(cx, |v, cx| v.slow_step(cx)).ok().flatten();
            }
        });
        if let Some(job) = &mut self.slow {
            job._timer = Some(timer);
        }
        cx.notify();
    }

    /// Sends what is due; the time until the next look, `None` once it is over.
    fn slow_step(&mut self, cx: &mut Context<Self>) -> Option<std::time::Duration> {
        let now = cx.background_executor().now();
        loop {
            let job = self.slow.as_mut()?;
            match job.paced.next(now, &self.session) {
                Next::Send(bytes) => {
                    if self.session.input_dropped() {
                        self.stop_slow(cx);
                        return None;
                    }
                    if !self.session.offer(bytes) {
                        // Typed in another pane of the group while the paste ran here.
                        if self.tell_unsent(cx) {
                            self.stop_slow(cx);
                            return None;
                        }
                        return Some(AGAIN);
                    }
                    job.paced.sent(now);
                }
                Next::Wait(d) => {
                    let shown = (job.paced.progress().0, job.paced.stuck(now));
                    if std::mem::replace(&mut job.shown, shown) != shown {
                        cx.notify();
                    }
                    return Some(d);
                }
                Next::Done => {
                    if job.full {
                        let text = myxterm_l10n::tr!(
                            "Not everything typed in the other panes during the slow paste was sent here: it was too much to keep."
                        );
                        self.add_note(NoteLevel::Warn, text.into(), cx);
                    }
                    self.slow = None;
                    cx.notify();
                    return None;
                }
            }
        }
    }

    /// Ends a running paste where it is, and the pane says where that was.
    pub(crate) fn stop_slow(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.slow.take() else {
            return;
        };
        let (line, lines) = job.paced.progress();
        let text = if job.paced.in_a_line() {
            myxterm_l10n::tr!(
                "The paste stopped inside line {line} of {lines}. The start of that line was sent.",
                line = line + 1,
                lines = lines
            )
        } else {
            myxterm_l10n::tr!(
                "The paste stopped after line {line} of {lines}.",
                line = line,
                lines = lines
            )
        };
        if let Some(close) = job.paced.cancel() {
            self.session.write(close);
        }
        self.add_note(NoteLevel::Warn, text, cx);
    }

    /// Keys while a paste runs; whether they were used here. Esc and Ctrl+C stop it, in the other panes of the group
    /// too: those run the same paste.
    pub(super) fn slow_keys(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> bool {
        let Some(job) = &mut self.slow else {
            return false;
        };
        let stuck = job.paced.stuck(cx.background_executor().now());
        match bytes {
            b"\x1b" | b"\x03" => {
                self.stop_slow(cx);
                if self.member {
                    cx.emit(TerminalEvent::PasteStopped);
                }
            }
            _ if stuck == Some(Stuck::Prompt) => return false,
            // The next thing the paste would send is this very key.
            b"\r" if stuck == Some(Stuck::Echo) => job.paced.go_on(),
            _ => job.held = true,
        }
        cx.notify();
        true
    }

    /// Keys from another pane of the group while a paste runs here: they come after it. Whether they were used here.
    pub(super) fn slow_mirrored(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> bool {
        let Some(job) = &mut self.slow else {
            return false;
        };
        if bytes == b"\x03" {
            self.stop_slow(cx);
        } else {
            job.full |= !job.paced.follow_keys(bytes);
        }
        true
    }

    /// Tests: the lines sent, all lines, and whether it waits for the user.
    #[cfg(test)]
    pub(crate) fn slow_for_test(&self) -> Option<(usize, usize, bool)> {
        let job = self.slow.as_ref()?;
        let (line, lines) = job.paced.progress();
        Some((line, lines, job.shown.1.is_some()))
    }

    /// Over the terminal's first line, which keeps its size.
    pub(super) fn slow_card(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let job = self.slow.as_ref()?;
        let (_, lines) = job.paced.progress();
        let (line, stuck) = job.shown;
        let mut text = match stuck {
            None => myxterm_l10n::tr!(
                "Pasting slowly: {line} of {lines} lines sent",
                line = line,
                lines = lines
            ),
            Some(Stuck::Echo) => myxterm_l10n::tr!(
                "Paste waits: the device doesn't show what was sent ({line} of {lines} lines). Enter goes on.",
                line = line,
                lines = lines
            ),
            Some(Stuck::Prompt) => myxterm_l10n::tr!(
                "Paste waits for the prompt ({line} of {lines} lines sent). You can type an answer.",
                line = line,
                lines = lines
            ),
        };
        if job.held && stuck != Some(Stuck::Prompt) {
            text.push(' ');
            text.push_str(myxterm_l10n::tr!(
                "Your typing is not sent until it ends; Esc stops it."
            ));
        }
        let text: SharedString = text.into();
        let stop = |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        let button = |id, label| {
            crate::workspace::focusable_flat(Self::strip_button(id, label))
                .debug_selector(move || id.into())
                .flex_none()
        };
        Some(
            div()
                .absolute()
                .top_2()
                .left_2()
                .right_2()
                .flex()
                .justify_end()
                .child(
                    div()
                        .debug_selector(|| "slow-paste".into())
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
                        .when(stuck.is_some(), |d| {
                            d.child(crate::assets::icon("warning", 13.0, color::WARN))
                        })
                        .child(
                            div()
                                .id("slow-paste-text")
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .tooltip(crate::files_panel::tip(text.clone(), &[]))
                                .child(text),
                        )
                        .when(stuck.is_some(), |d| {
                            d.child(
                                button(
                                    "slow-paste-on",
                                    myxterm_l10n::tr!(button, ctx = "slow paste", "Go on"),
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if let Some(job) = &mut this.slow {
                                            job.paced.go_on();
                                        }
                                        window.focus(&this.focus, cx);
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .child(
                            button(
                                "slow-paste-stop",
                                myxterm_l10n::tr!(button, ctx = "slow paste", "Stop"),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    window.focus(&this.focus, cx);
                                    this.slow_keys(b"\x1b", cx);
                                },
                            )),
                        ),
                ),
        )
    }
}

#[cfg(test)]
#[path = "slow_paste_tests.rs"]
mod tests;
