//! Whose keyboard layout counts (issue #544). As always, this computer makes the characters. A session can leave that to
//! the remote computer: then it gets the keys themselves and is told a layout to start with, which is also what a remote
//! desktop inside the remote desktop needs.

use super::*;
use myxterm_kbd_probe::{Physical, PhysicalKeys};
use myxterm_rdp::layout;
use myxterm_sessions::RdpKeyboard;

#[derive(Default)]
pub(super) struct Keys {
    /// The session's own choice.
    pub own: Option<RdpKeyboard>,
    /// What this connection was made with.
    by_key: bool,
    /// While such a desktop has the keyboard.
    probe: Option<PhysicalKeys>,
    #[cfg(test)]
    pub fake: Option<Physical>,
}

impl Keys {
    pub fn new(own: Option<RdpKeyboard>) -> Keys {
        Keys {
            own,
            ..Keys::default()
        }
    }

    /// A connection starts: the layout its remote computer is told.
    pub fn connect(&mut self, cx: &App) -> u32 {
        self.by_key = self.own.is_some();
        match self.own {
            // The characters are made here and typed on a US keyboard there (`myxterm_rdp::input`).
            None => layout::US,
            Some(RdpKeyboard::Remote) => {
                layout::from_os(cx.keyboard_layout().id()).unwrap_or(layout::US)
            }
            Some(RdpKeyboard::RemoteAs(id)) => id,
        }
    }

    pub fn by_key(&self) -> bool {
        self.by_key
    }

    /// The key of the key-down being handled; `None` for text without one, and in a session whose characters are made here.
    fn pressed(&mut self, k: &Keystroke, cx: &App) -> Option<Physical> {
        if !self.by_key {
            return None;
        }
        #[cfg(test)]
        if self.fake.is_some() {
            return self.fake;
        }
        let probe = self.probe.get_or_insert_with(PhysicalKeys::start);
        let typed = k.key_char.as_deref();
        probe
            .key(&k.key, typed, cx.keyboard_layout().id())
            .or_else(|| {
                // Linux names a key by the character it types, or by its place on a US keyboard when that isn't Latin: with
                // English, Russian, Ukrainian and the like the name is the place.
                let (scancode, _) = cfg!(target_os = "linux")
                    .then(|| myxterm_rdp::input::scancode(&k.key))
                    .flatten()?;
                Some(Physical {
                    scancode,
                    altgr: false,
                })
            })
    }
}

impl RdpView {
    /// The desktop has the keyboard now, or lets go of it: which key is pressed is watched only in between.
    pub(super) fn watch_keys(&mut self, on: bool) {
        self.keys.probe = (on && self.keys.by_key).then(PhysicalKeys::start);
    }

    /// Before modifiers or a key go out by key: which Alt is held, and the lock keys.
    pub(super) fn before_keys(&mut self, window: &Window) {
        if !self.keys.by_key {
            return;
        }
        // Windows reports AltGr as Ctrl and Alt.
        self.keyboard
            .set_altgr(myxterm_kbd_probe::altgr(), cfg!(windows));
        let out = self
            .keyboard
            .locks(window.capslock().on, myxterm_kbd_probe::num_lock());
        self.send(&out);
    }

    /// macOS gives a dead key to the input method before the desktop sees it. By key it is a key as any other.
    pub(super) fn dead_key(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let unnamed = Keystroke {
            modifiers: window.modifiers(),
            key: String::new(),
            key_char: None,
        };
        let held = mods(&unnamed.modifiers);
        self.send_by_key(&unnamed, held, window, cx)
    }

    /// Sends the pressed key itself in a session with the remote computer's layout. False: it has none, so it goes the way
    /// of text and names.
    pub(super) fn send_by_key(
        &mut self,
        k: &Keystroke,
        held: Mods,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(key) = self.keys.pressed(k, cx) else {
            return false;
        };
        let mut m = clipboard_chord(&k.key, held, cfg!(target_os = "macos"));
        // The key's name is its character here; the remote may read the key in the place of V as one, whatever this
        // layout types there.
        let name = match key.scancode {
            0x2E => "c",
            0x2F => "v",
            _ => k.key.as_str(),
        };
        if (is_paste(&k.key, m) || is_paste(name, m)) && !self.before_paste(cx) {
            return true; // a PROD multi-line paste waits for its confirming second press
        }
        if is_copy(&k.key, m) || is_copy(name, m) {
            self.copy_gesture = Some(Instant::now());
        }
        self.before_keys(window);
        if key.altgr {
            self.keyboard.set_altgr(true, false);
            m.alt = true;
        }
        let out = self
            .keyboard
            .physical(key.scancode, k.key_char.as_deref(), m);
        self.last_input = Some(Instant::now());
        self.send(&out);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::pane_ui_tests::{connected, sent};
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn by_key(rdp: &Entity<RdpView>, own: Option<RdpKeyboard>, cx: &mut VisualTestContext) -> u32 {
        cx.update(|window, cx| {
            rdp.update(cx, |v, cx| {
                v.keys.own = own;
                let told = v.keys.connect(cx);
                v.keyboard.by_key(v.keys.by_key());
                v.capture(window, cx);
                told
            })
        })
    }

    fn press(
        rdp: &Entity<RdpView>,
        key: &str,
        typed: Option<&str>,
        modifiers: gpui::Modifiers,
        at: Option<u16>,
        cx: &mut VisualTestContext,
    ) -> Vec<String> {
        sent(rdp, cx);
        rdp.update(cx, |v, _| {
            v.keys.fake = at.map(|scancode| Physical {
                scancode,
                altgr: false,
            })
        });
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.into(),
                key_char: typed.map(Into::into),
            },
            is_held: false,
            prefer_character_input: false,
        });
        sent(rdp, cx)
    }

    /// Issue #544: a session with the remote computer's layout sends the key that was pressed, on a Russian layout here as
    /// on an English one, and what has no key goes as text.
    #[gpui::test]
    fn the_remote_layout_gets_keys_and_this_one_characters(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let none = gpui::Modifiers::none();
        assert_eq!(by_key(&rdp, Some(RdpKeyboard::RemoteAs(0x419)), cx), 0x419);
        for typed in ["ф", "a"] {
            let s = press(&rdp, "a", Some(typed), none, Some(0x1E), cx);
            assert_eq!(
                s,
                [
                    "Key { scancode: 30, down: true }",
                    "Key { scancode: 30, down: false }"
                ]
            );
        }
        // The clipboard keys keep their meaning, by the place of the key too (Ctrl+М on a Russian layout).
        let ctrl = gpui::Modifiers::control();
        press(&rdp, "м", None, ctrl, Some(0x2E), cx);
        assert!(rdp.read_with(cx, |v, _| v.copy_gesture.is_some()));
        // A dead key starts no composition: the remote computer composes.
        sent(&rdp, cx);
        cx.update(|window, cx| {
            rdp.update(cx, |v, cx| {
                v.replace_and_mark_text_in_range(None, "´", None, window, cx);
                assert!(v.marked.is_none());
            })
        });
        assert_eq!(sent(&rdp, cx).len(), 2);
        // The desktop's text input is off, so no input method and no dead key comes in between.
        cx.update(|window, cx| {
            rdp.update(cx, |v, cx| {
                assert!(!v.accepts_text_input(window, cx));
                v.replace_text_in_range(None, "a", window, cx);
            })
        });
        assert!(
            sent(&rdp, cx).iter().all(|c| c.starts_with("Unicode")),
            "text without a key is the character it is"
        );
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.release_keyboard(cx)));
        assert_eq!(by_key(&rdp, None, cx), layout::US);
        let s = press(&rdp, "a", Some("a"), none, Some(0x1E), cx);
        assert!(
            s.iter().all(|c| !c.contains("SyncLocks")),
            "as before: {s:?}"
        );
        assert!(
            cx.update(|window, cx| { rdp.update(cx, |v, cx| v.accepts_text_input(window, cx)) })
        );
    }

    /// The lock keys are told when the desktop gets the keyboard, before any key.
    #[gpui::test]
    fn the_lock_keys_come_first(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        sent(&rdp, cx);
        by_key(&rdp, Some(RdpKeyboard::Remote), cx);
        let s = sent(&rdp, cx);
        assert!(s[0].starts_with("SyncLocks"), "{s:?}");
        cx.update(|window, cx| rdp.update(cx, |v, _| v.before_keys(window)));
        assert!(sent(&rdp, cx).is_empty(), "once");
    }
}
