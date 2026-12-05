//! A masked field for secrets: passwords, key passphrases, masked keyboard-interactive answers (VAULT_102_R1
//! F3, DES-005 §9.2).
//!
//! Unlike [`crate::text_input::TextInput`]:
//! - the text lives in one fixed-capacity buffer ([`SecretBuf`], [`SecretBuf::CAPACITY`] bytes) that is edited in
//!   place and never reallocated; removed bytes are zeroed at once, the whole buffer on clear, take and drop;
//! - no `String` or `SharedString` ever holds the text; the screen shows only one bullet per character;
//! - no input method or text-input handler: characters come from key events only (so the IME and accessibility
//!   text APIs never see the value), no selection, no copy or cut;
//! - paste takes the first line of the clipboard text, then wipes that copy;
//! - the value leaves only through [`SecureInput::take_secret`] / [`SecureInput::take_with`] /
//!   [`SecureInput::take_zeroizing`], which copy it straight into a zeroizing type (an engine [`Secret`], a vault
//!   secret, a `Zeroizing<String>`) and wipe the buffer; "type it again" fields are compared in place
//!   ([`SecureInput::same_as`]) and never leave at all;
//! - on macOS, Secure Keyboard Entry is on while the field has the keyboard focus and its window is the active one
//!   ([`myxterm_kbd_probe::SecureEntry`]: one paired enable/disable per field, released on blur, when the window or
//!   application loses the keyboard, and on drop). Windows and Linux have no equivalent call; nothing is done there.
//!
//! - while focused, a hint under the field says when the keyboard input source is not a Latin layout or Caps Lock
//!   is on (a password typed in Cyrillic, or in capitals, is rejected by the server); typing is never blocked. The
//!   input source is read through [`KeyboardProbe`] when the field gains focus and on every key; Caps Lock from the
//!   window's modifier state.
//!
//! Not done yet: dead keys and IME composition (characters that need composition can't be typed here).

use crate::theme::{self, c, color, size};
use crate::{Copy, Paste};
use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, KeyDownEvent, ModifiersChangedEvent, Pixels,
    Subscription, Window, div, prelude::*, px,
};
use myxterm_kbd_probe::{InputSource, SecureEntry};
use myxterm_ssh::Secret;
use std::cell::Cell;
use std::rc::Rc;
use zeroize::{Zeroize, Zeroizing};

/// The secret bytes of a field. Plain data, so its wiping is unit-tested without a window.
pub struct SecretBuf {
    /// Wiped on every removal, on clear, take and drop (see `Drop`).
    bytes: Box<[u8; SecretBuf::CAPACITY]>,
    len: usize,
    #[cfg(test)]
    on_drop: Option<std::sync::Arc<std::sync::Mutex<Option<bool>>>>,
}

impl SecretBuf {
    /// Largest secret a field holds (the vault's `MAX_SECRET`). Typing beyond it is ignored.
    pub const CAPACITY: usize = 1024;

    pub fn new() -> SecretBuf {
        SecretBuf {
            bytes: Box::new([0u8; SecretBuf::CAPACITY]),
            len: 0,
            #[cfg(test)]
            on_drop: None,
        }
    }

    /// Appends one character; control characters and overflow are refused. Returns whether it was added.
    pub fn push(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        let n = ch.len_utf8();
        if self.len + n > Self::CAPACITY {
            return false;
        }
        ch.encode_utf8(&mut self.bytes[self.len..self.len + n]);
        self.len += n;
        true
    }

    /// Removes the last character and zeroes its bytes.
    pub fn backspace(&mut self) {
        if self.len == 0 {
            return;
        }
        let mut start = self.len - 1;
        // Walk back to the first byte of the UTF-8 sequence (continuation bytes are 0b10xx_xxxx).
        while start > 0 && self.bytes[start] & 0xC0 == 0x80 {
            start -= 1;
        }
        self.bytes[start..self.len].zeroize();
        self.len = start;
    }

    pub fn clear(&mut self) {
        self.bytes[..].zeroize();
        self.len = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of characters, for the bullets. Never the characters themselves.
    pub fn chars(&self) -> usize {
        self.bytes[..self.len]
            .iter()
            .filter(|b| **b & 0xC0 != 0x80)
            .count()
    }

    /// Hands the value over as an engine secret (copied straight into its zeroizing storage) and wipes the buffer.
    pub fn take(&mut self) -> Secret {
        self.take_with(|s| Secret::new(s))
    }

    /// Lends the value once to `into`, which must copy it straight into a zeroizing type (a vault secret, a
    /// `Zeroizing<String>`), then wipes the buffer. Never build a plain `String` or a `format!` from it.
    pub fn take_with<T>(&mut self, into: impl FnOnce(&str) -> T) -> T {
        // Only whole characters are ever pushed, so this is valid UTF-8; an impossible failure yields an empty value.
        let out = into(std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default());
        self.clear();
        out
    }

    /// Whether two fields hold the same value ("type it again"), compared in place: neither value is copied.
    pub fn same_as(&self, other: &SecretBuf) -> bool {
        self.bytes[..self.len] == other.bytes[..other.len]
    }

    #[cfg(test)]
    fn raw(&self) -> &[u8] {
        &self.bytes[..]
    }
}

impl Default for SecretBuf {
    fn default() -> Self {
        SecretBuf::new()
    }
}

impl Drop for SecretBuf {
    fn drop(&mut self) {
        self.clear();
        #[cfg(test)]
        if let Some(hook) = &self.on_drop {
            *hook.lock().unwrap() = Some(self.bytes.iter().all(|b| *b == 0));
        }
    }
}

/// Where the field learns the keyboard input source (a trait so the hint logic is tested without an OS).
pub trait KeyboardProbe {
    fn input_source(&self) -> Option<InputSource>;
}

/// The OS input source (`myxterm-kbd-probe`; `None` on Linux).
pub struct SystemKeyboard;

impl KeyboardProbe for SystemKeyboard {
    fn input_source(&self) -> Option<InputSource> {
        myxterm_kbd_probe::current()
    }
}

/// The hint lines under a focused secret field: a non-Latin input source, Caps Lock on. Empty when neither.
pub fn password_hints(source: Option<&InputSource>, caps_lock: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = source.filter(|s| !s.latin) {
        let name = if s.name.trim().is_empty() {
            "not a Latin layout"
        } else {
            s.name.trim()
        };
        out.push(format!(
            "Keyboard: {name} \u{2014} passwords usually need a Latin layout"
        ));
    }
    if caps_lock {
        out.push("Caps Lock is on".to_string());
    }
    out
}

pub struct SecureInput {
    buf: SecretBuf,
    focus: FocusHandle,
    placeholder: &'static str,
    probe: Rc<dyn KeyboardProbe>,
    /// The input source as last read (on focus and on every key), for the hint.
    source: Option<InputSource>,
    was_focused: bool,
    /// macOS Secure Keyboard Entry while this field has the keyboard (released on blur, window change and drop).
    secure: SecureEntry,
    /// Focus, blur and window-activation listeners, registered at the first frame (they need the window).
    watch: Option<[Subscription; 3]>,
    /// Where the field was drawn in the last frame, for a form that scrolls its focused field into view.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Focusable for SecureInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SecureInput {
    pub fn new(placeholder: &'static str, cx: &mut Context<Self>) -> SecureInput {
        SecureInput {
            buf: SecretBuf::new(),
            focus: cx.focus_handle(),
            placeholder,
            probe: Rc::new(SystemKeyboard),
            source: None,
            was_focused: false,
            secure: SecureEntry::system(),
            watch: None,
            bounds: Rc::new(Cell::new(None)),
        }
    }

    /// Follows the field's focus and its window's activation for Secure Keyboard Entry. The frame alone is not
    /// enough: a field that is hidden or whose window goes to the background may not be drawn again.
    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) -> [Subscription; 3] {
        let focus = self.focus.clone();
        [
            cx.on_focus(&focus, window, |this, window, _| {
                this.secure.set(true, window.is_window_active());
            }),
            cx.on_blur(&focus, window, |this, _, _| {
                this.secure.set_focused(false);
            }),
            cx.observe_window_activation(window, |this, window, _| {
                this.secure.set_window_active(window.is_window_active());
            }),
        ]
    }

    /// Where the field was drawn in the last frame (window coordinates), if it was drawn.
    pub fn painted_bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds.get()
    }

    fn probe_source(&mut self) {
        self.source = self.probe.input_source();
    }

    fn modifiers_changed(
        &mut self,
        _: &ModifiersChangedEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Caps Lock (read at render) or a layout switch bound to a modifier.
        self.probe_source();
        cx.notify();
    }

    /// Whether nothing was typed (the only thing the field tells about its value besides the bullet count).
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Moves the value out as a [`Secret`] and wipes the field.
    pub fn take_secret(&mut self, cx: &mut Context<Self>) -> Secret {
        cx.notify();
        self.buf.take()
    }

    /// Lends the value once to `into` (which copies it straight into a zeroizing type) and wipes the field.
    pub fn take_with<T>(&mut self, cx: &mut Context<Self>, into: impl FnOnce(&str) -> T) -> T {
        cx.notify();
        self.buf.take_with(into)
    }

    /// Moves the value out as a zeroizing string (what key generation takes) and wipes the field.
    pub fn take_zeroizing(&mut self, cx: &mut Context<Self>) -> Zeroizing<String> {
        self.take_with(cx, |s| Zeroizing::new(String::from(s)))
    }

    /// Wipes the field (a closed or cancelled form).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.buf.clear();
        cx.notify();
    }

    /// Number of characters typed (a minimum-length rule). Never the characters themselves.
    pub fn char_count(&self) -> usize {
        self.buf.chars()
    }

    /// Whether this field and `other` hold the same value, compared in place ("type it again").
    pub fn same_as(&self, other: &SecureInput) -> bool {
        self.buf.same_as(&other.buf)
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(mut text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
            return;
        };
        for ch in text.lines().next().unwrap_or("").chars() {
            if !self.buf.push(ch) {
                break;
            }
        }
        // The clipboard keeps its own copy; ours is wiped.
        text.zeroize();
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        // A layout switch is seen by the next key (the OS keeps its switch shortcut to itself).
        let before = self.source.clone();
        self.probe_source();
        if self.source != before {
            cx.notify();
        }
        let k = &ev.keystroke;
        let m = &k.modifiers;
        let mac = cfg!(target_os = "macos");
        match k.key.as_str() {
            // Enter, Escape and Tab belong to the card around the field (submit, cancel, next field).
            "enter" | "escape" | "tab" => return,
            "backspace" => {
                if m.alt || m.platform || m.control {
                    self.buf.clear(); // word / line delete: the whole secret
                } else {
                    self.buf.backspace();
                }
            }
            "v" if !mac && m.control && !m.alt => self.paste(cx),
            _ => {
                // Chords (app shortcuts) are not text, except AltGr on Windows/Linux (reported as Ctrl+Alt), which
                // types characters such as @ or € on many layouts.
                let altgr = !mac && m.control && m.alt;
                if m.platform || (m.control && !altgr) {
                    return;
                }
                match k.key_char.as_deref() {
                    Some(text) => {
                        for ch in text.chars() {
                            self.buf.push(ch);
                        }
                    }
                    None => return,
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for SecureInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        if focused && !self.was_focused {
            self.probe_source();
        }
        self.was_focused = focused;
        if self.watch.is_none() {
            self.watch = Some(self.watch(window, cx));
        }
        // A focused field being drawn is in the window; the listeners above cover the frames that don't come.
        self.secure.set(focused, window.is_window_active());
        let hints = if focused {
            password_hints(self.source.as_ref(), window.capslock().on)
        } else {
            Vec::new()
        };
        let n = self.buf.chars();
        let shown: String = if self.buf.is_empty() {
            String::new()
        } else {
            "•".repeat(n.min(64))
        };
        let field = div()
            .id("secure-input")
            .key_context("SecureInput")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|_, _: &Copy, _, _| {})) // never copies
            // Focus on press, like the text field (a click that ends outside the field still focuses it).
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    // Keep the press: a pane around the field must not take the focus back (see TextInput).
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .w_full()
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(size::UI_TEXT))
            .font_family(theme::MONO_FONT)
            .cursor(gpui::CursorStyle::IBeam)
            .relative()
            .child({
                let bounds = self.bounds.clone();
                gpui::canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
            })
            .child(if n == 0 {
                div()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(self.placeholder)
            } else {
                div().text_color(c(color::TEXT)).child(shown)
            })
            .when(focused, |d| {
                d.child(div().w(px(1.5)).h(px(16.0)).bg(c(color::ACCENT)))
            });
        // The same enabled-input box as the text field above it (fill, border, focus ring): never "disabled" grey.
        let field = crate::text_input::field_box(field, focused, focused);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(field)
            .children(hints.into_iter().enumerate().map(|(i, h)| {
                div()
                    .id(("secure-input-hint", i))
                    .role(gpui::Role::Status)
                    .aria_label(h.clone())
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child(crate::assets::icon("warning", 12.0, color::WARN).flex_none())
                    .child(div().flex_1().min_w_0().child(h))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const CANARY: &str = "CANARY-ü€-pass";

    fn filled() -> SecretBuf {
        let mut b = SecretBuf::new();
        for ch in CANARY.chars() {
            assert!(b.push(ch));
        }
        b
    }

    #[test]
    fn the_secret_field_has_the_enabled_input_fill_in_every_theme() {
        use crate::text_input::field_fill;
        use crate::theme::{Theme, color};
        // The owner's Windows light-theme report: the password field was the grey inset (the "disabled" look)
        // while the user-name field above it was white. Both now draw `field_box` with this fill.
        assert_eq!(field_fill(Theme::Light), color::RAISED);
        assert_ne!(field_fill(Theme::Light), color::APP);
        assert_eq!(field_fill(Theme::Dark), color::APP);
        assert_eq!(field_fill(Theme::HighContrast), color::APP);
        // And SecureInput draws that box (not a fill of its own).
        let src = include_str!("secure_input.rs");
        let start = src.find("impl Render for SecureInput").unwrap();
        let end = start + src[start..].find("#[cfg(test)]").unwrap();
        let render = &src[start..end];
        assert!(render.contains("text_input::field_box(field, focused, focused)"));
        assert!(
            !render.contains(&format!("bg(c(color::{}))", "APP")),
            "no fill of its own in SecureInput's render"
        );
    }

    struct Fake(Option<InputSource>);

    impl KeyboardProbe for Fake {
        fn input_source(&self) -> Option<InputSource> {
            self.0.clone()
        }
    }

    fn src(name: &str, latin: bool) -> Option<InputSource> {
        Some(InputSource {
            name: name.into(),
            latin,
        })
    }

    #[test]
    fn hints_name_a_non_latin_layout_and_caps_lock() {
        let russian = Fake(src("Русская", false));
        assert_eq!(
            password_hints(russian.input_source().as_ref(), false),
            vec!["Keyboard: Русская \u{2014} passwords usually need a Latin layout".to_string()]
        );
        assert_eq!(
            password_hints(russian.input_source().as_ref(), true),
            vec![
                "Keyboard: Русская \u{2014} passwords usually need a Latin layout".to_string(),
                "Caps Lock is on".to_string()
            ]
        );
        // Latin layouts (US, German, French...) and an unknown source: no layout hint.
        for probe in [
            Fake(src("U.S.", true)),
            Fake(src("German", true)),
            Fake(None),
        ] {
            assert!(password_hints(probe.input_source().as_ref(), false).is_empty());
            assert_eq!(
                password_hints(probe.input_source().as_ref(), true),
                vec!["Caps Lock is on".to_string()]
            );
        }
        // A nameless non-Latin source still says why.
        assert_eq!(
            password_hints(src(" ", false).as_ref(), false),
            vec![
                "Keyboard: not a Latin layout \u{2014} passwords usually need a Latin layout"
                    .to_string()
            ]
        );
    }

    #[test]
    fn take_moves_the_value_out_and_wipes_the_buffer() {
        let mut b = filled();
        assert_eq!(b.chars(), CANARY.chars().count());
        let s = b.take();
        assert_eq!(s.expose(), CANARY);
        assert!(b.is_empty());
        assert!(b.raw().iter().all(|x| *x == 0), "wiped after take");
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
    }

    #[test]
    fn take_with_lends_the_value_once_and_wipes_the_buffer() {
        // The vault's secret type (credentials, the session editor's Change password).
        let mut b = filled();
        let v = b.take_with(|s| myxterm_vault::Secret::from_slice(s.as_bytes()));
        assert_eq!(v.expose(), CANARY.as_bytes());
        assert!(b.is_empty());
        assert!(b.raw().iter().all(|x| *x == 0), "wiped after take_with");
        // A zeroizing string (key generation): exactly the value, no spare capacity holding a second copy.
        let mut b = filled();
        let z = b.take_with(|s| Zeroizing::new(String::from(s)));
        assert_eq!(z.as_str(), CANARY);
        assert_eq!(z.capacity(), CANARY.len());
        assert!(b.raw().iter().all(|x| *x == 0));
        // Taking from an empty field gives an empty value.
        assert!(b.take_with(|s| s.is_empty()));
    }

    #[test]
    fn type_it_again_is_compared_in_place() {
        let (a, mut b) = (filled(), filled());
        assert!(a.same_as(&b));
        b.backspace();
        assert!(!a.same_as(&b));
        b.push('S'); // same length, another character
        assert!(!a.same_as(&b));
        b.clear();
        assert!(!a.same_as(&b));
        assert!(SecretBuf::new().same_as(&b));
        // Comparing copied nothing out: both buffers still hold only what was typed.
        assert_eq!(&a.raw()[..CANARY.len()], CANARY.as_bytes());
        assert!(a.raw()[CANARY.len()..].iter().all(|x| *x == 0));
    }

    #[test]
    fn no_secret_is_typed_into_a_text_input() {
        // BUG-074: the credential, key-passphrase and Change-password fields were `TextInput::masked()`, whose text
        // is a `SharedString` rebuilt on every keystroke and handed out as a plain `String`. The masked text field
        // is gone; every secret field in the app is a `SecureInput`. (The one `TextInput` on a sign-in card is a
        // keyboard-interactive answer the server asked to show.)
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let masked = [".mas", "ked()"].concat();
        let mut seen = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                let src = std::fs::read_to_string(&path).unwrap();
                assert!(
                    !src.contains(&masked),
                    "{}: a masked TextInput",
                    path.display()
                );
                seen += 1;
            }
        }
        assert!(seen > 20, "the app's sources were read");
        // The fields themselves, by type, where they are declared.
        for (file, src, fields) in [
            (
                "credentials_view.rs",
                include_str!("credentials_view.rs"),
                &[
                    "kp_password: Entity<SecureInput>",
                    "secret: Entity<SecureInput>",
                    "confirm: Entity<SecureInput>",
                ][..],
            ),
            (
                "keys_view.rs",
                include_str!("keys_view.rs"),
                &["pass: Entity<SecureInput>", "again: Entity<SecureInput>"][..],
            ),
            (
                // The session editor's Change password and the "Change saved password…" sheet share these fields.
                "password_change.rs",
                include_str!("password_change.rs"),
                &["secret: Entity<SecureInput>", "again: Entity<SecureInput>"][..],
            ),
            (
                "session_editor.rs",
                include_str!("session_editor.rs"),
                &["type PasswordChange = crate::password_change::PasswordFields;"][..],
            ),
            (
                "rdp_view.rs",
                include_str!("rdp_view.rs"),
                &["password: gpui::Entity<SecureInput>"][..],
            ),
            (
                "auth_card.rs",
                include_str!("auth_card.rs"),
                &["Secret(Entity<SecureInput>)"][..],
            ),
        ] {
            for field in fields {
                assert!(src.contains(field), "{file}: {field}");
            }
        }
    }

    #[test]
    fn secure_keyboard_entry_follows_focus_and_the_window() {
        // The pairing itself is tested in myxterm-kbd-probe; here: the field owns one and feeds it from the frame,
        // the focus and blur listeners and the window's activation.
        let src = include_str!("secure_input.rs");
        let body = &src[..src.find("mod tests {").unwrap_or(src.len())];
        for needle in [
            "secure: SecureEntry::system()",
            "cx.on_focus(&focus, window",
            "cx.on_blur(&focus, window",
            "cx.observe_window_activation(window",
            "self.secure.set(focused, window.is_window_active())",
        ] {
            assert!(body.contains(needle), "{needle}");
        }
    }

    #[test]
    fn backspace_zeroes_whole_characters_in_place() {
        let mut b = filled();
        b.backspace(); // "s"
        b.backspace();
        b.backspace();
        b.backspace();
        b.backspace(); // "-"
        b.backspace(); // "€" (3 bytes)
        let kept = "CANARY-ü".len();
        assert_eq!(&b.raw()[..kept], "CANARY-ü".as_bytes());
        assert!(b.raw()[kept..].iter().all(|x| *x == 0));
        assert_eq!(b.take().expose(), "CANARY-ü");
    }

    #[test]
    fn wiped_on_drop() {
        let hook = Arc::new(Mutex::new(None));
        let mut b = filled();
        b.on_drop = Some(hook.clone());
        drop(b);
        assert_eq!(*hook.lock().unwrap(), Some(true));
    }

    #[test]
    fn capacity_is_fixed_and_controls_are_refused() {
        let mut b = SecretBuf::new();
        assert!(!b.push('\n'));
        assert!(!b.push('\u{7}'));
        for _ in 0..SecretBuf::CAPACITY {
            assert!(b.push('x'));
        }
        assert!(!b.push('x'), "full: refused, never reallocated");
        assert_eq!(b.chars(), SecretBuf::CAPACITY);
        b.clear();
        assert!(b.raw().iter().all(|x| *x == 0));
    }
}
