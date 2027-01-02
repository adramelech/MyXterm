//! Input crossing the boundary: platform events (OS px → layout px) and the text-input handler the platform asks
//! for IME geometry (layout px → OS px).

use crate::{bounds_to_os, current, point_to_layout};
use gpui::{
    App, Bounds, ClipboardItem, FileDropEvent, FocusHandle, InputHandler, Pixels, PlatformInput,
    Point, ScrollDelta, TextInputConfiguration, UTF16Selection, Window,
};
use std::cell::Cell;
use std::ops::Range;

/// A platform event in layout px: every position divided by `u`, pixel scroll deltas too (so touchpad scrolling moves
/// the content as far on screen as at 100 %); line deltas, keys and modifiers unchanged. No allocation. At `u == 1.0`
/// the event is returned as it came.
///
/// The `match` names every variant and has no `_` arm: a variant GPUI adds fails to compile here.
pub fn input_to_layout(input: PlatformInput, u: f32) -> PlatformInput {
    if u == 1.0 {
        return input;
    }
    let p = |v: Point<Pixels>| point_to_layout(v, u);
    match input {
        PlatformInput::KeyDown(e) => PlatformInput::KeyDown(e),
        PlatformInput::KeyUp(e) => PlatformInput::KeyUp(e),
        PlatformInput::ModifiersChanged(e) => PlatformInput::ModifiersChanged(e),
        PlatformInput::MouseDown(mut e) => {
            e.position = p(e.position);
            PlatformInput::MouseDown(e)
        }
        PlatformInput::MouseUp(mut e) => {
            e.position = p(e.position);
            PlatformInput::MouseUp(e)
        }
        PlatformInput::MousePressure(mut e) => {
            e.position = p(e.position);
            PlatformInput::MousePressure(e)
        }
        PlatformInput::MouseMove(mut e) => {
            e.position = p(e.position);
            PlatformInput::MouseMove(e)
        }
        PlatformInput::MouseExited(mut e) => {
            e.position = p(e.position);
            PlatformInput::MouseExited(e)
        }
        PlatformInput::Scroll(mut e) => {
            e.position = p(e.position);
            e.delta = match e.delta {
                ScrollDelta::Pixels(d) => ScrollDelta::Pixels(p(d)),
                ScrollDelta::Lines(l) => ScrollDelta::Lines(l),
            };
            PlatformInput::Scroll(e)
        }
        PlatformInput::Pinch(mut e) => {
            e.position = p(e.position);
            PlatformInput::Pinch(e)
        }
        PlatformInput::LongPress(mut e) => {
            e.position = p(e.position);
            e.start_position = p(e.start_position);
            PlatformInput::LongPress(e)
        }
        PlatformInput::TouchDrag(mut e) => {
            e.position = p(e.position);
            e.start_position = p(e.start_position);
            PlatformInput::TouchDrag(e)
        }
        PlatformInput::BackGesture(mut e) => {
            e.start_position = p(e.start_position);
            PlatformInput::BackGesture(e)
        }
        PlatformInput::FileDrop(e) => PlatformInput::FileDrop(match e {
            FileDropEvent::Entered { position, paths } => FileDropEvent::Entered {
                position: p(position),
                paths,
            },
            FileDropEvent::Pending { position } => FileDropEvent::Pending {
                position: p(position),
            },
            FileDropEvent::Submit { position } => FileDropEvent::Submit {
                position: p(position),
            },
            FileDropEvent::Exited => FileDropEvent::Exited,
            FileDropEvent::Ended => FileDropEvent::Ended,
        }),
        PlatformInput::Touch(mut e) => {
            e.position = p(e.position);
            e.predicted_position = e.predicted_position.map(p);
            PlatformInput::Touch(e)
        }
    }
}

fn open() -> bool {
    false
}

thread_local! {
    static CLOSED: Cell<fn() -> bool> = const { Cell::new(open) };
}

/// From here on no field of this thread's windows takes text from the system while `closed` says so. An input method
/// writes its text into the field that has the keyboard without any keystroke, so whoever stops keystrokes must stop
/// this, too. It is asked at each text, not when the field is drawn.
pub fn no_text_while(closed: fn() -> bool) {
    CLOSED.set(closed);
}

/// An app text-input handler whose geometry is in OS px, as the platform expects it: bounds it reports are
/// multiplied by `U`, the point the platform asks about is divided. `U` is read at each call ([`current`]), so a live
/// change is seen at once. Text is dropped while [`no_text_while`] says so. Everything else is forwarded.
pub struct ScaledInputHandler<H>(pub H);

/// `Window::handle_input` with the handler wrapped in [`ScaledInputHandler`]. The app calls this, never the raw
/// method (its `clippy.toml` disallows it), so no input handler can be registered unscaled.
#[allow(clippy::disallowed_methods)]
pub fn handle_input(
    window: &mut Window,
    focus_handle: &FocusHandle,
    input_handler: impl InputHandler,
    cx: &App,
) {
    window.handle_input(focus_handle, ScaledInputHandler(input_handler), cx);
}

#[deny(clippy::missing_trait_methods)]
impl<H: InputHandler> InputHandler for ScaledInputHandler<H> {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.0
            .selected_text_range(ignore_disabled_input, window, cx)
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.0.marked_text_range(window, cx)
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.0
            .text_for_range(range_utf16, adjusted_range, window, cx)
    }

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if CLOSED.get()() {
            return;
        }
        self.0
            .replace_text_in_range(replacement_range, text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if CLOSED.get()() {
            return;
        }
        self.0.replace_and_mark_text_in_range(
            range_utf16,
            new_text,
            new_selected_range,
            window,
            cx,
        );
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.0.unmark_text(window, cx);
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut App) {
        if CLOSED.get()() {
            return;
        }
        self.0.paste(item, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let u = current(cx);
        self.0
            .bounds_for_range(range_utf16, window, cx)
            .map(|b| bounds_to_os(b, u))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Bounds<Pixels>> {
        let u = current(cx);
        let mut v = self.0.selection_bounds_for_range(range_utf16, window, cx);
        for b in &mut v {
            *b = bounds_to_os(*b, u);
        }
        v
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        let u = current(cx);
        self.0
            .character_index_for_point(point_to_layout(point, u), window, cx)
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.set_selected_text_range(range_utf16, window, cx);
    }

    fn element_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        let u = current(cx);
        self.0
            .element_bounds(window, cx)
            .map(|b| bounds_to_os(b, u))
    }

    fn text_length_utf16(&mut self, window: &mut Window, cx: &mut App) -> Option<usize> {
        self.0.text_length_utf16(window, cx)
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        self.0.apple_press_and_hold_enabled()
    }

    fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.accepts_text_input(window, cx)
    }

    fn text_input_editable_range(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Range<usize>> {
        self.0.text_input_editable_range(window, cx)
    }

    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.prefers_ime_for_printable_keys(window, cx)
    }

    fn text_input_configuration(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> TextInputConfiguration {
        self.0.text_input_configuration(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        BackGestureEvent, ExternalPaths, KeyDownEvent, Keystroke, LongPressEvent, Modifiers,
        ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
        MousePressureEvent, MouseUpEvent, PinchEvent, ScrollEvent, TouchDragEvent, TouchEvent,
        TouchPhase, point, px,
    };

    fn pt(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    /// One case per `PlatformInput` variant (design §8.1): positions divided by U, pixel scroll deltas divided, line
    /// deltas and key events untouched.
    #[test]
    fn every_event_variant_is_converted() {
        let u = 1.25;
        let at = pt(125.0, 250.0);
        let want = pt(100.0, 200.0);
        let pos = |i: &PlatformInput| -> Option<Point<Pixels>> {
            Some(match i {
                PlatformInput::MouseDown(e) => e.position,
                PlatformInput::MouseUp(e) => e.position,
                PlatformInput::MousePressure(e) => e.position,
                PlatformInput::MouseMove(e) => e.position,
                PlatformInput::MouseExited(e) => e.position,
                PlatformInput::Scroll(e) => e.position,
                PlatformInput::Pinch(e) => e.position,
                PlatformInput::LongPress(e) => {
                    assert_eq!(e.start_position, pt(10.0, 20.0));
                    e.position
                }
                PlatformInput::TouchDrag(e) => {
                    assert_eq!(e.start_position, pt(10.0, 20.0));
                    e.position
                }
                PlatformInput::BackGesture(e) => e.start_position,
                PlatformInput::Touch(e) => {
                    assert_eq!(e.predicted_position, Some(pt(10.0, 20.0)));
                    e.position
                }
                PlatformInput::FileDrop(FileDropEvent::Entered { position, .. })
                | PlatformInput::FileDrop(FileDropEvent::Pending { position })
                | PlatformInput::FileDrop(FileDropEvent::Submit { position }) => *position,
                _ => return None,
            })
        };
        let start = pt(12.5, 25.0);
        let events = vec![
            PlatformInput::MouseDown(MouseDownEvent {
                position: at,
                button: MouseButton::Left,
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                position: at,
                button: MouseButton::Left,
                ..Default::default()
            }),
            PlatformInput::MousePressure(MousePressureEvent {
                position: at,
                ..Default::default()
            }),
            PlatformInput::MouseMove(MouseMoveEvent {
                position: at,
                ..Default::default()
            }),
            PlatformInput::MouseExited(MouseExitEvent {
                position: at,
                ..Default::default()
            }),
            PlatformInput::Scroll(ScrollEvent {
                position: at,
                delta: ScrollDelta::Pixels(pt(-12.5, 25.0)),
                ..Default::default()
            }),
            PlatformInput::Pinch(PinchEvent {
                position: at,
                delta: 0.5,
                ..Default::default()
            }),
            PlatformInput::LongPress(LongPressEvent {
                phase: TouchPhase::Started,
                start_position: start,
                position: at,
            }),
            PlatformInput::TouchDrag(TouchDragEvent {
                phase: TouchPhase::Moved,
                start_position: start,
                position: at,
            }),
            PlatformInput::BackGesture(BackGestureEvent {
                start_position: at,
                progress: 0.5,
                ..Default::default()
            }),
            PlatformInput::Touch(TouchEvent {
                position: at,
                predicted_position: Some(start),
                ..Default::default()
            }),
            PlatformInput::FileDrop(FileDropEvent::Entered {
                position: at,
                paths: ExternalPaths(Default::default()),
            }),
            PlatformInput::FileDrop(FileDropEvent::Pending { position: at }),
            PlatformInput::FileDrop(FileDropEvent::Submit { position: at }),
        ];
        let n = events.len();
        for e in events {
            let out = input_to_layout(e.clone(), u);
            assert_eq!(pos(&out), Some(want), "{e:?}");
            // At 100 % the same event comes back.
            assert_eq!(
                format!("{:?}", input_to_layout(e.clone(), 1.0)),
                format!("{e:?}")
            );
            if let PlatformInput::Scroll(s) = &out {
                assert!(matches!(s.delta, ScrollDelta::Pixels(d) if d == pt(-10.0, 20.0)));
            }
            if let PlatformInput::Pinch(p) = &out {
                assert_eq!(p.delta, 0.5, "a pinch's scale delta has no unit");
            }
        }
        assert_eq!(n, 14);
        // Line deltas, keys and modifiers are not geometry.
        let lines = PlatformInput::Scroll(ScrollEvent {
            position: at,
            delta: ScrollDelta::Lines(point(0.0, 3.0)),
            ..Default::default()
        });
        let PlatformInput::Scroll(s) = input_to_layout(lines, u) else {
            panic!()
        };
        assert!(matches!(s.delta, ScrollDelta::Lines(l) if l == point(0.0, 3.0)));
        let key = PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("a").expect("a"),
            is_held: false,
            prefer_character_input: false,
        });
        assert_eq!(
            format!("{:?}", input_to_layout(key.clone(), u)),
            format!("{key:?}")
        );
        let m = PlatformInput::ModifiersChanged(ModifiersChangedEvent {
            modifiers: Modifiers::shift(),
            ..Default::default()
        });
        assert_eq!(
            format!("{:?}", input_to_layout(m.clone(), u)),
            format!("{m:?}")
        );
        for e in [FileDropEvent::Exited, FileDropEvent::Ended] {
            let i = PlatformInput::FileDrop(e);
            assert_eq!(
                format!("{:?}", input_to_layout(i.clone(), u)),
                format!("{i:?}")
            );
        }
    }
}
