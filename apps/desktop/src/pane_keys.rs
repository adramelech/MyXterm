//! Keys for programs that asked for more than xterm's (TERM-115, the kitty keyboard protocol). The bytes are
//! `myxterm_terminal::kitty`'s; here is which keys are told: only one whose press went to this pane is let go in it.

use super::*;
use myxterm_terminal::kitty::{Key, KeyEvent};

/// More keys than a person holds; a release can get lost.
const MOST: usize = 8;

pub(super) fn key_of(ev: &KeyDownEvent, mods: Mods, held: bool) -> Typed {
    Typed::Key(Key {
        key: ev.keystroke.key.clone(),
        text: ev.keystroke.key_char.clone(),
        mods,
        event: if held {
            KeyEvent::Repeat
        } else {
            KeyEvent::Press
        },
    })
}

impl TerminalView {
    pub(super) fn key_went_down(&mut self, key: &str) {
        if !self.keys_down.iter().any(|k| k == key) {
            if self.keys_down.len() == MOST {
                self.keys_down.remove(0);
            }
            self.keys_down.push(key.into());
        }
    }

    /// Whether the program in front has a code for a key that xterm has none for, such as Ctrl+1.
    pub(super) fn only_its_own(&self, key: &Typed, mods: Mods) -> bool {
        mods.ctrl
            && !(crate::platform::CTRL_ALT_IS_ALTGR && mods.alt)
            && self.session.asked_keys().encode(key, b"").is_some()
    }

    pub(super) fn key_let_go(&mut self, ev: &gpui::KeyUpEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let Some(i) = self.keys_down.iter().position(|d| *d == k.key) else {
            return;
        };
        self.keys_down.swap_remove(i);
        if !self.can_take_input(cx) || self.marked.is_some() {
            return;
        }
        let typed = Typed::Key(Key {
            key: k.key.clone(),
            text: None,
            mods: Mods {
                ctrl: k.modifiers.control,
                alt: k.modifiers.alt,
                shift: k.modifiers.shift,
            },
            event: KeyEvent::Release,
        });
        self.tell_release(&typed);
        if self.member {
            cx.emit(TerminalEvent::Input {
                bytes: Vec::new(),
                typed,
            });
        }
    }

    /// Not input of a person: it moves nothing and is no part of a line.
    pub(super) fn tell_release(&mut self, typed: &Typed) {
        if self.slow.is_none() && self.session.asked_keys().wants_releases() {
            self.session.write_typed(typed, Vec::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::scrollbar_tests::{pane_fed, settle};
    use super::*;
    use gpui::{KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};
    use std::io::Write as _;

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse(key).expect("key"),
            is_held: false,
            prefer_character_input: false,
        });
    }

    fn let_go(cx: &mut VisualTestContext, key: &'static str) {
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).expect("key"),
        });
    }

    #[gpui::test]
    fn a_program_gets_the_keys_it_asked_for(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (term, wire, mut feed, cx) = pane_fed(cx, b"$ ");
        settle(cx);
        let sent = || {
            let bytes = std::mem::take(&mut *wire.0.lock().expect("wire"));
            String::from_utf8(bytes)
                .expect("UTF-8")
                .replace('\x1b', "^[")
        };
        sent();
        for key in ["escape", "ctrl-i", "shift-enter", "ctrl-1"] {
            press(cx, key);
            let_go(cx, key);
        }
        cx.simulate_input("a");
        settle(cx);
        assert_eq!(sent(), "^[\t\ra", "nobody asked");

        feed.write_all(b"\x1b[>1u\x1b[?u").expect("feed");
        settle(cx);
        assert_eq!(sent(), "^[[?1u");
        for key in ["escape", "ctrl-i", "shift-enter", "ctrl-1", "enter"] {
            press(cx, key);
            let_go(cx, key);
        }
        cx.simulate_input("a");
        settle(cx);
        assert_eq!(sent(), "^[[27u^[[105;5u^[[13;2u^[[49;5u\ra");

        // Releases too; only of keys that went down here, and not after the pane lost the keyboard.
        feed.write_all(b"\x1b[=3u").expect("feed");
        settle(cx);
        let_go(cx, "ctrl-x");
        press(cx, "up");
        let_go(cx, "up");
        press(cx, "down");
        cx.update(|window, cx| window.blur(cx));
        settle(cx);
        cx.update(|window, cx| {
            let focus = term.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        settle(cx);
        let_go(cx, "down");
        settle(cx);
        assert_eq!(sent(), "^[[A^[[1;1:3A^[[B");

        // Watch only: a key that is let go after the lock says nothing.
        press(cx, "up");
        settle(cx);
        sent();
        term.update(cx, |t, cx| t.press_watch(cx));
        let_go(cx, "up");
        settle(cx);
        assert_eq!(sent(), "");
        term.update(cx, |t, cx| t.press_watch(cx));
        settle(cx);
        sent();

        // Typed for the whole group: each program gets what it asked for itself.
        let escape = Typed::Key(Key {
            key: "escape".into(),
            text: None,
            mods: Mods::default(),
            event: KeyEvent::Press,
        });
        term.update(cx, |t, cx| t.send_input(b"\x1b", &escape, cx));
        feed.write_all(b"\x1b[<u").expect("feed");
        settle(cx);
        term.update(cx, |t, cx| t.send_input(b"\x1b", &escape, cx));
        settle(cx);
        assert_eq!(sent(), "^[[27u^[");
    }
}
