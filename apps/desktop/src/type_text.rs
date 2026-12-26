//! "Type the clipboard" (TERM-121): the clipboard's text as key presses into a remote desktop, for places a paste
//! doesn't reach: a sign-in screen, a server's console over iLO or iDRAC, a VM's console.
//!
//! The sheet shows what will be typed and where, and keeps the keyboard while it types, so nothing the user presses
//! gets in between; Esc stops at once. The text is taken once, when the sheet opens, and is gone with it.

use super::notices::Closed;
use super::*;
use gpui::Task;
use std::time::Duration;

/// Longer texts take minutes, and a file is the better way.
const MAX_CHARS: usize = 5_000;
const NORMAL: Duration = Duration::from_millis(15);
/// For consoles that lose keys (management boards, serial lines behind a console).
const SLOW: Duration = Duration::from_millis(120);

/// What is typed, and what of the clipboard isn't.
#[derive(Debug, PartialEq, Eq)]
struct Text {
    chars: Vec<char>,
    enters: usize,
    /// Characters no key makes (escape codes and the like).
    left_out: usize,
    /// One word, so probably a password: covered until asked for.
    covered: bool,
}

impl Text {
    /// The line break at the end is left out: whoever copied a line wants to press Enter themself.
    fn of(raw: &str) -> Text {
        let text = raw.replace("\r\n", "\n").replace('\r', "\n");
        let all = text.trim_end_matches('\n');
        let chars: Vec<char> = (all.chars())
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        Text {
            enters: chars.iter().filter(|c| **c == '\n').count(),
            left_out: all.chars().count() - chars.len(),
            covered: !chars.is_empty() && !chars.iter().any(|c| c.is_whitespace()),
            chars,
        }
    }
}

pub(super) enum Target {
    Rdp(gpui::WeakEntity<crate::rdp_view::RdpView>),
    Vnc(gpui::WeakEntity<crate::vnc_view::VncView>),
}

impl Target {
    /// Whether keys get there now (connected, not view-only).
    fn ready(&self, cx: &App) -> bool {
        match self {
            Target::Rdp(v) => v.upgrade().is_some_and(|v| v.read(cx).can_type()),
            Target::Vnc(v) => v.upgrade().is_some_and(|v| v.read(cx).can_type()),
        }
    }

    fn type_char(&self, ch: char, cx: &mut App) -> bool {
        match self {
            Target::Rdp(v) => v.update(cx, |v, _| v.type_char(ch)),
            Target::Vnc(v) => v.update(cx, |v, _| v.type_char(ch)),
        }
        .unwrap_or(false)
    }
}

pub(super) struct TypeSheet {
    target: Target,
    host: String,
    prod: bool,
    text: Text,
    shown: bool,
    slow: bool,
    sent: usize,
    typing: Option<Task<()>>,
    stopped: bool,
    focus: FocusHandle,
}

impl gpui::EventEmitter<Closed> for TypeSheet {}

impl TypeSheet {
    /// Why it can't start, if so.
    fn problem(&self, cx: &App) -> Option<String> {
        if self.text.chars.is_empty() {
            Some(tr!("The clipboard has no text.").into())
        } else if self.text.chars.len() > MAX_CHARS {
            Some(tr!(
                "The text is too long to type ({n} characters, the limit is {max}). Send it as a file.",
                n = self.text.chars.len(),
                max = MAX_CHARS
            ))
        } else if self.stopped && !self.target.ready(cx) {
            Some(tr!("Stopped: the tab doesn't take keys any more.").into())
        } else if !self.target.ready(cx) {
            Some(
                tr!("This tab doesn't take keys now: it isn't connected, or it is view-only.")
                    .into(),
            )
        } else {
            None
        }
    }

    fn pause(&self) -> Duration {
        if self.slow { SLOW } else { NORMAL }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing.is_some() || self.problem(cx).is_some() {
            return;
        }
        (self.sent, self.stopped) = (0, false);
        // The button that was pressed goes away, and with it the keyboard: Esc must still get here (BUG-254).
        window.focus(&self.focus, cx);
        let pause = self.pause();
        self.typing = Some(cx.spawn(async move |this, cx| {
            loop {
                let more = this.update(cx, |v, cx| v.step(cx)).unwrap_or(false);
                if !more {
                    return;
                }
                cx.background_executor().timer(pause).await;
            }
        }));
        cx.notify();
    }

    /// One character. False: done, or the tab took no more.
    fn step(&mut self, cx: &mut Context<Self>) -> bool {
        cx.notify();
        let Some(ch) = self.text.chars.get(self.sent).copied() else {
            cx.emit(Closed);
            return false;
        };
        if !self.target.type_char(ch, cx) {
            self.typing = None;
            self.stopped = true;
            return false;
        }
        self.sent += 1;
        true
    }

    /// Esc: stops the typing first, closes second.
    fn escape(&mut self, cx: &mut Context<Self>) {
        if self.typing.take().is_some() {
            self.stopped = true;
            cx.notify();
        } else {
            cx.emit(Closed);
        }
    }

    fn preview(&self) -> String {
        if self.text.covered && !self.shown {
            return "\u{2022}".repeat(self.text.chars.len().min(24));
        }
        // Enough to recognise it; the count below says how much there is.
        let mut s: String = self.text.chars.iter().take(600).collect();
        if self.text.chars.len() > 600 {
            s.push('…');
        }
        s
    }

    fn said(&self) -> String {
        let n = self.text.chars.len();
        if self.typing.is_some() || self.sent > 0 {
            return tr!("{sent} of {n} characters typed", sent = self.sent, n = n);
        }
        let mut s = trn!(n = n, one = "{n} character", other = "{n} characters");
        // Said when it is long enough to wait for.
        let secs = (n as u128 * self.pause().as_millis()).div_ceil(1000) as usize;
        if secs >= 5 {
            s += " · ";
            s += &if secs < 90 {
                trn!(
                    n = secs,
                    one = "at least {n} second",
                    other = "at least {n} seconds"
                )
            } else {
                trn!(
                    n = secs / 60,
                    one = "at least {n} minute",
                    other = "at least {n} minutes"
                )
            };
        }
        if self.text.enters > 0 {
            s += " · ";
            s += &trn!(
                n = self.text.enters,
                one = "Enter is pressed {n} time",
                other = "Enter is pressed {n} times"
            );
        }
        if self.text.left_out > 0 {
            s += " · ";
            s += &trn!(
                n = self.text.left_out,
                one = "{n} character can't be typed and is left out",
                other = "{n} characters can't be typed and are left out"
            );
        }
        s
    }
}

impl Render for TypeSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (problem, typing) = (self.problem(cx), self.typing.is_some());
        let title = tr!("Type the clipboard as keys");
        let toggle = |id: &'static str, on: bool, label: &'static str| {
            Workspace::button(id, if on { "check" } else { "" }, label, false).aria_selected(on)
        };
        super::notices::sheet_frame("type-sheet", title, &self.focus, 560.0)
            .on_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                match k.key.as_str() {
                    "escape" => v.escape(cx),
                    // To a PROD host only the button starts it, never the Enter still down from the menu.
                    "enter" if !v.prod && !ev.is_held && !k.modifiers.modified() => {
                        v.start(window, cx)
                    },
                    _ if v.typing.is_some() => {}
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::MONO_FONT)
                            .text_color(c(color::TEXT))
                            .child(self.host.clone()),
                    )
                    .when(self.prod, |d| d.child(super::env_plate("prod", true))),
            )
            .child(
                crate::page_scroll::block("type-preview-bar", div().w_full().min_h_0().flex().flex_col(), div()
                    .id("type-preview")
                    .debug_selector(|| "type-preview".into())
                    .max_h(px(180.0))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(px(size::R_MD))
                    .bg(c(color::APP))
                    .border_1()
                    .border_color(c(color::SEPARATOR_STRONG))
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT))
                    .child(self.preview())),
            )
            .child(
                div()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(self.said()),
            )
            .children(problem.clone().map(|p| {
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_color(c(color::TEXT))
                    .child(icon("warning", 14.0, color::WARN))
                    .child(div().flex_1().min_w_0().child(p))
            }))
            .child(
                div()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("Click the field on the remote screen first. If letters come out wrong, set the same keyboard layout there.")),
            )
            .footer(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .when(!typing, |d| {
                        d.child(
                            toggle("type-slow", self.slow, tr!("Slowly")).on_click(cx.listener(
                                |v, _, _, cx| {
                                    v.slow = !v.slow;
                                    cx.notify();
                                },
                            )),
                        )
                        .when(self.text.covered, |d| {
                            d.child(
                                toggle("type-show", self.shown, tr!("Show the text")).on_click(
                                    cx.listener(|v, _, _, cx| {
                                        v.shown = !v.shown;
                                        cx.notify();
                                    }),
                                ),
                            )
                        })
                    })
                    .child(div().flex_1())
                    .child(
                        Workspace::button(
                            "type-cancel",
                            "",
                            if typing {
                                tr!(button, ctx = "typing keys", "Stop")
                            } else {
                                tr!(button, ctx = "typing keys", "Close")
                            },
                            false,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.escape(cx))),
                    )
                    .when(!typing && problem.is_none(), |d| {
                        d.child(
                            Workspace::button(
                                "type-start",
                                "keyboard",
                                tr!(button, ctx = "typing keys", "Type"),
                                true,
                            )
                            .debug_selector(|| "type-start".into())
                            .on_click(cx.listener(|v, _, window, cx| v.start(window, cx))),
                        )
                    }),
            )
            .finish()
    }
}

impl Workspace {
    pub(super) fn type_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (target, host, prod) = match self.tabs.get(self.active_in(window)) {
            Some(Tab::Rdp(v)) => {
                let r = v.read(cx);
                (Target::Rdp(v.downgrade()), r.title(), r.is_prod())
            }
            Some(Tab::Vnc(v)) => {
                let r = v.read(cx);
                (Target::Vnc(v.downgrade()), r.title(), r.is_prod())
            }
            _ => {
                return self.push_toast(
                    tr!("Open the RDP or VNC tab to type into first.").into(),
                    cx,
                );
            }
        };
        self.open_type_sheet((target, host, prod), window, cx);
    }

    fn open_type_sheet(
        &mut self,
        (target, host, prod): (Target, String, bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = (cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
        let sheet = cx.new(|cx| TypeSheet {
            target,
            host,
            prod,
            text: Text::of(&raw),
            shown: false,
            slow: false,
            sent: 0,
            typing: None,
            stopped: false,
            focus: cx.focus_handle(),
        });
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }
}

#[cfg(all(test, target_os = "macos"))]
impl Workspace {
    pub(super) fn type_clipboard_for_picture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let nowhere = Target::Rdp(gpui::WeakEntity::new_invalid());
        self.open_type_sheet((nowhere, "192.0.2.44:3389".into(), true), w, cx);
    }
}

#[cfg(test)]
#[path = "type_text_tests.rs"]
mod tests;
