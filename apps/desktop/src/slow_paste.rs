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
    /// It is for this pane only: the others of a multi-input group don't run it (AUTO-001).
    alone: bool,
    /// [`TerminalView::alone_line`] by what was sent so far.
    line_waits: bool,
    /// Enter comes behind this text, if nothing forbids it then ([`TerminalView::run_line`]).
    enter: Option<Run>,
    _timer: Option<Task<()>>,
    /// What the card was drawn for: the lines sent, what is overdue, and whether it is for this pane only.
    shown: (usize, Option<Stuck>, bool),
    /// A key was held back, so the card says that.
    held: bool,
    /// Something from the other panes didn't fit any more.
    full: bool,
}

/// Enter and Ctrl+C: the line at the prompt was run, or is gone. Not Ctrl+U: cmd.exe, and PowerShell with its usual keys, don't
/// clear the line with it, and which shell this is nobody says for sure.
pub(super) fn ends_line(keys: &[u8]) -> bool {
    keys.iter().any(|b| matches!(b, b'\r' | b'\n' | 3))
}

/// Whether text that only this pane got waits at the prompt after a paste; `was`: before it. In doubt it does. Only a
/// line break runs it, and not one in a bracketed paste.
fn waits_after(was: bool, text: &str, alone: bool, bracketed: bool) -> bool {
    let breaks = ['\n', '\r'];
    if bracketed || !text.contains(breaks) {
        was || alone
    } else {
        alone && !text.ends_with(breaks)
    }
}

impl SlowPaste {
    /// The text for this pane only is still being sent. What came from the group meanwhile waits behind it.
    fn runs_alone(&self) -> bool {
        self.alone && self.paced.first_runs()
    }

    /// The lines sent and all lines, of its own text or of the group's behind it.
    fn progress(&self) -> (usize, usize) {
        match self.alone {
            true => self.paced.progress_apart(),
            false => self.paced.progress(),
        }
    }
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
    /// Every paste goes to the session here: at once, or at the session's own pace. The paste guard has run. `alone`: the other
    /// panes of a multi-input group don't get it.
    pub(super) fn paste_now(&mut self, text: &str, alone: bool, cx: &mut Context<Self>) {
        let bracketed = self.session.bracketed_paste();
        let enter = self.enter_next.take();
        if let Some(job) = &mut self.slow {
            // Only from other panes: this pane's own second paste is refused before it gets here.
            job.full |= !job.paced.follow_text(text, bracketed);
            return cx.notify();
        }
        let pace = pace(&self.options);
        if !pace.is_on() {
            if !self.tmux_paste(text) {
                if !self.session.paste(text) {
                    if enter.is_some() {
                        self.add_note(NoteLevel::Warn, no_input().into(), cx);
                    }
                    return cx.notify();
                }
                self.root_follow(cx);
            }
            self.alone_line = waits_after(self.alone_line, text, alone, bracketed);
            if let Some(run) = enter {
                self.run_line(run, cx);
            }
            return cx.notify();
        }
        let now = cx.background_executor().now();
        self.line_buf.poison();
        let mut paced = Paced::new(text, bracketed, pace, now, &self.session);
        if enter.is_some() {
            paced = paced.before_enter(text, &self.session);
        }
        self.slow = Some(SlowPaste {
            paced,
            alone,
            line_waits: self.alone_line,
            enter,
            _timer: None,
            shown: (0, None, alone),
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
                    let ran = ends_line(&bytes) && !job.paced.in_a_block();
                    let own = job.runs_alone();
                    if !self.session.offer(bytes) {
                        return Some(AGAIN);
                    }
                    job.line_waits = !ran && (own || job.line_waits);
                    job.paced.sent(now);
                }
                Next::Wait(d) => {
                    let shown = (job.progress().0, job.paced.stuck(now), job.runs_alone());
                    if std::mem::replace(&mut job.shown, shown) != shown {
                        cx.notify();
                    }
                    return Some(d);
                }
                Next::Done => {
                    self.alone_line = job.line_waits;
                    let enter = job.enter.take();
                    if job.full {
                        let text = myxterm_l10n::tr!(
                            "Not everything typed in the other panes during the slow paste was sent here: it was too much to keep."
                        );
                        self.add_note(NoteLevel::Warn, text.into(), cx);
                    }
                    self.slow = None;
                    if let Some(run) = enter {
                        self.run_line(run, cx);
                    }
                    cx.notify();
                    return None;
                }
            }
        }
    }

    /// Ends a running paste where it is, and the pane says where that was.
    pub(crate) fn stop_slow(&mut self, cx: &mut Context<Self>) {
        let Some(mut job) = self.slow.take() else {
            return;
        };
        let (line, lines) = job.progress();
        self.alone_line = job.line_waits;
        let dropped = job.alone && job.paced.drop_later();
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
        if dropped {
            self.say_dropped(cx);
        }
    }

    fn say_dropped(&mut self, cx: &mut Context<Self>) {
        let text = myxterm_l10n::tr!(
            "What came from the other panes during this paste was not sent here."
        );
        self.add_note(NoteLevel::Warn, text.into(), cx);
    }

    /// A paste runs that is for this pane only: what is typed now answers it, and is for this pane, too.
    pub(crate) fn pastes_alone(&self) -> bool {
        self.slow.as_ref().is_some_and(SlowPaste::runs_alone)
    }

    /// The paste of the whole group was stopped in another pane. One of this pane alone goes on, without what came after it
    /// from the others.
    pub(crate) fn stop_group_paste(&mut self, cx: &mut Context<Self>) {
        match &mut self.slow {
            Some(job) if job.runs_alone() => {
                if job.paced.drop_later() {
                    self.say_dropped(cx);
                }
            }
            _ => self.stop_slow(cx),
        }
    }

    /// Keys while a paste runs; whether they were used here. Esc and Ctrl+C stop it, in the other panes of the group
    /// too if those run the same paste.
    pub(super) fn slow_keys(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> bool {
        let Some(job) = &mut self.slow else {
            return false;
        };
        let stuck = job.paced.stuck(cx.background_executor().now());
        match bytes {
            b"\x1b" | b"\x03" => {
                let alone = job.runs_alone();
                self.stop_slow(cx);
                if self.member && !alone {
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
            self.stop_group_paste(cx);
        } else {
            job.full |= !job.paced.follow_keys(bytes);
        }
        true
    }

    /// Presses Enter behind the text that is there now. At a slow pace it was put there a while ago, so what forbids it is asked
    /// again.
    fn run_line(&mut self, run: Run, cx: &mut Context<Self>) {
        if run.on_empty {
            let start = self.session.cursor_point();
            self.line_buf.known(&run.text, start);
        }
        let prod_place = crate::place::leads_to_prod(&self.identity);
        let why = self.no_enter(&run.text, None, prod_place).or_else(|| {
            (!self.press_enter(cx)).then(|| {
                myxterm_l10n::tr!(
                    "Inserted without Enter: the terminal couldn't take it right now. Look at the line before you press Enter."
                )
            })
        });
        if let Some(why) = why {
            return self.add_note(NoteLevel::Warn, why.into(), cx);
        }
        // Its echo may still be under way, so the Enter alone doesn't always record it.
        if run.on_empty
            && let Some(text) = crate::cmd_history::worth_keeping(&run.text)
        {
            cx.emit(TerminalEvent::Command { text, here: None });
        }
    }

    /// Tests: the lines sent, all lines, and whether it waits for the user.
    #[cfg(test)]
    pub(crate) fn slow_for_test(&self) -> Option<(usize, usize, bool)> {
        let job = self.slow.as_ref()?;
        let (line, lines) = job.paced.progress();
        Some((line, lines, job.shown.1.is_some()))
    }

    /// A card over the terminal, which keeps its size: at the top, or at the bottom while the cursor's line is in the upper
    /// half. All of its text is in sight, in more lines if the pane is narrow.
    fn over_terminal(&self, card: impl IntoElement) -> gpui::Div {
        let row = self.last_cursor.map_or(f32::MAX, |(_, row)| row.into());
        let half = self.bounds.map_or(0.0, |b| f32::from(b.size.height) / 2.0);
        let low = self.find.is_some() || row * f32::from(self.cell.1) < half;
        // Above the plate of the group.
        let bottom = px(if self.member { 32.0 } else { 8.0 });
        div()
            .absolute()
            .left_2()
            .right_2()
            .map(|d| if low { d.bottom(bottom) } else { d.top_2() })
            .flex()
            .justify_end()
            .child(card)
    }

    pub(super) fn slow_card(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let job = self.slow.as_ref()?;
        let (line, lines) = job.progress();
        let (stuck, alone) = (job.shown.1, job.runs_alone());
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
            self.over_terminal(
                div()
                    .debug_selector(|| "slow-paste".into())
                    .occlude()
                    .on_mouse_down(MouseButton::Left, stop)
                    .on_mouse_down(MouseButton::Right, stop)
                    .on_mouse_down(MouseButton::Middle, stop)
                    .min_w_0()
                    .min_h(px(30.0))
                    .px_2()
                    .flex()
                    .flex_wrap()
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
                    .when(alone && self.member, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "slow-paste-alone".into())
                                .flex_none()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(myxterm_l10n::tr!(
                                    safety,
                                    ctx = "slow paste",
                                    "This pane only"
                                )),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "slow-paste-text".into())
                            .min_w_0()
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
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus, cx);
                            this.slow_keys(b"\x1b", cx);
                        })),
                    ),
            ),
        )
    }
}

impl TerminalView {
    /// While a line waits at the prompt that only this pane of a multi-input group got: the Enter goes to all of them. A
    /// click hides it, because a program such as an editor may have taken the line without Enter.
    pub(super) fn alone_card(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let shown = self.alone_line
            && self.member
            && !self.exited
            && !self.watch_only()
            && self.slow.is_none()
            && self.pending_paste.is_none();
        let card = || {
            div()
                .id("alone-line")
                .debug_selector(|| "alone-line".into())
                .occlude()
                .cursor_pointer()
                .tooltip(crate::files_panel::tip(
                    myxterm_l10n::tr!("Click to hide this"),
                    &[],
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.alone_line = false;
                        window.focus(&this.focus, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .min_w_0()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(size::R_SM))
                .border_1()
                .border_color(c(color::BORDER))
                .bg(c(color::SURFACE))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(crate::assets::icon("warning", 13.0, color::WARN))
                .child(div().min_w_0().child(myxterm_l10n::tr!(
                    safety,
                    "Only this pane got this line. Enter goes to the whole group."
                )))
        };
        shown.then(|| self.over_terminal(card()))
    }
}

#[cfg(test)]
#[path = "slow_paste_tests.rs"]
mod tests;
