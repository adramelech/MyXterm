//! Copy mode in a pane (TERM-117): the keys, the line at the bottom that says what they do, and the labels on what can be
//! picked. The cursor, marking and what a key means are in `myxterm_terminal::copy_mode`. While it is on, no key, paste or
//! mouse click of this pane reaches the program.

use super::*;
use myxterm_terminal::copy_mode::{self as mode, Ask, Step};
use myxterm_terminal::hints::{self, Hint};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Copying {
    /// The count typed before a step ("12j").
    count: u32,
    pick: Option<Pick>,
}

struct Pick {
    hints: Vec<Hint>,
    /// Text to its label.
    labels: HashMap<String, String>,
    typed: String,
    /// Asked for on its own: Esc then ends copy mode too.
    alone: bool,
}

impl Pick {
    /// What can still be meant after the letters typed so far, with the label.
    fn left(&self) -> impl Iterator<Item = (&Hint, &str)> {
        (self.hints.iter()).filter_map(|h| {
            let label = self.labels.get(&h.text)?;
            label
                .starts_with(&self.typed)
                .then_some((h, label.as_str()))
        })
    }
}

/// A label to draw: its row and first column, the letters.
pub(super) type Label = (u16, u16, String);

impl TerminalView {
    pub(crate) fn copy_mode(&self) -> bool {
        self.session.copy_mode()
    }

    /// Whether a card has the keyboard, which copy mode would take away from it.
    fn asks_something(&self) -> bool {
        self.link_card.is_some() || self.pending_paste.is_some() || self.upload_asks()
    }

    fn begin_copy_mode(&mut self, cx: &mut Context<Self>) -> bool {
        if self.asks_something() {
            return false;
        }
        self.link_focus = None;
        self.suggest_close_list();
        self.marked = None;
        self.end_mouse_press(cx);
        self.copying = Copying::default();
        self.break_note = None;
        self.session.enter_copy_mode();
        cx.notify();
        true
    }

    fn end_copy_mode(&mut self, cx: &mut Context<Self>) {
        // The key that ended it may stay down: its repeats are not the program's.
        self.held_key.arm();
        self.copying = Copying::default();
        self.session.leave_copy_mode();
        cx.notify();
    }

    pub(super) fn toggle_copy_mode(
        &mut self,
        _: &CopyMode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let repeats = crate::held_key::shortcut_repeats(cx);
        if !self.session.copy_mode() {
            self.begin_copy_mode(cx);
        } else if !repeats {
            self.end_copy_mode(cx);
        }
    }

    pub(super) fn pick_text(&mut self, _: &PickText, _window: &mut Window, cx: &mut Context<Self>) {
        let alone = !self.session.copy_mode();
        if alone && !self.begin_copy_mode(cx) {
            return;
        }
        self.start_pick(alone, cx);
    }

    fn start_pick(&mut self, alone: bool, cx: &mut Context<Self>) {
        let hints = self.session.visible_hints();
        if hints.is_empty() {
            if alone {
                self.end_copy_mode(cx);
            }
            return self.say(
                myxterm_l10n::tr!("No address, link, hash or path on the screen"),
                cx,
            );
        }
        self.copying.pick = Some(Pick {
            labels: hints::labels(&hints, &HashMap::new()),
            hints,
            typed: String::new(),
            alone,
        });
        cx.notify();
    }

    /// The screen changed under the labels: they follow their text.
    pub(super) fn refresh_pick(&mut self) {
        let Some(pick) = self.copying.pick.as_mut() else {
            return;
        };
        if !self.session.copy_mode() {
            // A new session took the pane over.
            self.copying = Copying::default();
            return;
        }
        pick.hints = self.session.visible_hints();
        let labels = hints::labels(&pick.hints, &pick.labels);
        if labels.values().next().map(String::len) != pick.labels.values().next().map(String::len) {
            pick.typed.clear();
        }
        pick.labels = labels;
    }

    pub(super) fn pick_labels(&self) -> Vec<Label> {
        (self.copying.pick.iter())
            .flat_map(Pick::left)
            .map(|(h, l)| {
                let col = self.columns(h.row).map_or(h.col, |c| c.shown(h.col));
                (h.row, col, l.to_string())
            })
            .collect()
    }

    fn copied(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.end_copy_mode(cx);
        self.say(myxterm_l10n::tr!("Copied to the clipboard"), cx);
    }

    /// A key while copy mode is on. Whether it was one: then it goes nowhere else.
    pub(super) fn copy_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.session.copy_mode() {
            return false;
        }
        let k = &ev.keystroke;
        let held = crate::held_key::held(ev, cx);
        if self.copying.pick.is_some() {
            if !held && !k.modifiers.control && !k.modifiers.alt {
                self.pick_key(k, cx);
            }
            return true;
        }
        if k.modifiers.alt {
            return true;
        }
        let asked = mode::ask(
            &k.key,
            k.key_char.as_deref(),
            k.modifiers.control,
            k.modifiers.shift,
        );
        let count = std::mem::take(&mut self.copying.count);
        match asked {
            None => {}
            // "0" alone is the start of the line, behind another digit it is one.
            Some(Ask::Digit(0)) if count == 0 => self.session.copy_step(Step::LineStart, 1),
            Some(Ask::Digit(d)) => {
                self.copying.count = (count * 10 + u32::from(d)).min(mode::MAX_COUNT);
            }
            Some(Ask::Go(step)) => self.session.copy_step(step, count.max(1)),
            // A key that stays down moves on, and does nothing else twice.
            Some(_) if held => {}
            Some(Ask::Mark(kind)) => self.session.copy_mark(kind),
            Some(Ask::Copy) => match self.session.selection_text() {
                Some(text) => self.copied(text, cx),
                None => self.say(
                    myxterm_l10n::tr!("Nothing is marked yet: V starts marking"),
                    cx,
                ),
            },
            Some(Ask::CopyLine) => {
                if let Some(text) = self.session.copy_line() {
                    self.copied(text, cx);
                }
            }
            Some(Ask::Back) if self.session.has_selection() => self.session.selection_clear(),
            Some(Ask::Back | Ask::Leave) => self.end_copy_mode(cx),
            Some(Ask::Find) => self.open_find(&Find, window, cx),
            Some(Ask::Pick) => self.start_pick(false, cx),
        }
        self.sb_poke(cx);
        cx.notify();
        true
    }

    fn pick_key(&mut self, k: &gpui::Keystroke, cx: &mut Context<Self>) {
        let Some(pick) = self.copying.pick.as_mut() else {
            return;
        };
        match k.key.as_str() {
            "escape" if pick.alone => self.end_copy_mode(cx),
            "escape" => self.copying.pick = None,
            "backspace" => {
                pick.typed.pop();
            }
            key => {
                let Some(c) = mode::letter(key, k.key_char.as_deref(), false) else {
                    return;
                };
                pick.typed.push(c.to_ascii_lowercase());
                let mut left = pick.left();
                match left.next() {
                    // Not a label: the letter doesn't count.
                    None => {
                        drop(left);
                        pick.typed.pop();
                    }
                    Some((h, label)) if label == pick.typed => {
                        let text = h.text.clone();
                        drop(left);
                        self.copied(text, cx);
                    }
                    Some(_) => {}
                }
            }
        }
        cx.notify();
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn copy_mode_for_test(&mut self, labels: bool, cx: &mut Context<Self>) {
        self.begin_copy_mode(cx);
        if labels {
            self.start_pick(true, cx);
        } else {
            self.session.copy_step(Step::Up, 3);
            self.session.copy_mark(myxterm_terminal::SelectKind::Simple);
            self.session.copy_step(Step::WordEnd(true), 3);
        }
    }

    /// What was meant for the program while copy mode is on isn't sent; the strip says so.
    pub(super) fn copy_mode_holds(&mut self, cx: &mut Context<Self>) -> bool {
        let on = self.session.copy_mode();
        if on {
            self.say(
                myxterm_l10n::tr!("Not sent: copy mode is on. Esc ends it"),
                cx,
            );
        }
        on
    }

    /// The line at the bottom: that copy mode is on, and the keys that matter now. Drawn over the text, so the program
    /// keeps its size.
    pub(super) fn copy_plate(&self) -> Option<impl IntoElement> {
        if !self.session.copy_mode() {
            return None;
        }
        let keys = match &self.copying.pick {
            Some(p) if p.typed.is_empty() => {
                myxterm_l10n::tr!("Type a label to copy that text   ·   Esc: done").to_string()
            }
            Some(p) => myxterm_l10n::tr!(
                "{typed}…   ·   Backspace: other letter   ·   Esc: done",
                typed = p.typed.to_uppercase()
            ),
            None if self.session.has_selection() => {
                myxterm_l10n::tr!("Enter or Y: copy   ·   V: end marking   ·   Esc: undo")
                    .to_string()
            }
            None => myxterm_l10n::tr!(
                "Arrows or HJKL: move   ·   V: mark   ·   F: pick   ·   /: find   ·   Esc: done"
            )
            .to_string(),
        };
        Some(
            div()
                .absolute()
                .bottom(px(8.0))
                .left(px(12.0))
                .right(px(12.0))
                .flex()
                .child(
                    div()
                        .debug_selector(|| "copy-plate".into())
                        .max_w_full()
                        .px_2()
                        .py_1()
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .rounded(px(size::R_SM))
                        .shadow(theme::elevation(1))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x_2()
                        .text_size(px(size::UI_SECONDARY))
                        .child(crate::assets::icon("copy", 12.0, color::TEXT_SECONDARY))
                        .child(
                            div()
                                .text_color(c(color::TEXT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(myxterm_l10n::tr!(ctx = "plate", "Copy mode")),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_color(c(color::TEXT_SECONDARY))
                                // A key and what it does stay on one line.
                                .child(keys.replace(": ", ":\u{a0}")),
                        ),
                ),
        )
    }
}

/// Draws the labels over the first cells of what they stand for, in the colours of the current search match.
pub(super) fn paint(
    labels: &[Label],
    palette: &Palette,
    cells: crate::line_times::Cells,
    (font, size): (gpui::Font, Pixels),
    window: &mut Window,
    cx: &mut App,
) {
    for (row, col, label) in labels {
        let at = point(
            cells.origin.x + cells.width * f32::from(*col),
            cells.origin.y + cells.height * f32::from(*row),
        );
        let wide = cells.width * label.len() as f32;
        window.paint_quad(fill(
            Bounds::new(at, gsize(wide, cells.height)),
            lit(palette.search_current),
        ));
        let run = TextRun {
            len: label.len(),
            font: gpui::Font {
                weight: FontWeight::BOLD,
                ..font.clone()
            },
            color: lit(palette.search_current_text),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(
            SharedString::from(label.to_uppercase()),
            size,
            &[run],
            Some(cells.width),
        );
        let _ = shaped.paint(at, cells.height, TextAlign::Left, None, window, cx);
    }
}

#[cfg(test)]
#[path = "copy_view_tests.rs"]
mod tests;
