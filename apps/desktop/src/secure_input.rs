//! A masked field for secrets: passwords, key passphrases, masked keyboard-interactive answers (VAULT_102_R1
//! F3, DES-005 §9.2).
//!
//! Unlike [`crate::text_input::TextInput`]:
//! - the text lives in one fixed-capacity buffer ([`SecretBuf`], [`SecretBuf::CAPACITY`] bytes) that is edited in
//!   place and never reallocated; removed bytes are zeroed at once, the whole buffer on clear, take and drop;
//! - no `String` or `SharedString` ever holds the text; the screen shows only one bullet per character;
//! - characters come only as text the OS commits (its text-input system: [`EntityInputHandler`]), never from a
//!   key-down's own character: on macOS GPUI derives that from the physical key code, so text typed without a
//!   matching key (Dictation, Text Replacement, the emoji picker, automation: Unicode key events with key code 0)
//!   arrived as "a" for every character. Two different same-length entries were then "the same" and the wrong
//!   secret was stored (BUG-088). The handler never gives the value back (`text_for_range` is `None`), refuses
//!   composition (marked text is never held) and keeps the field's control-character filter and capacity; no
//!   selection, no copy or cut;
//! - paste takes the first line of the clipboard text, then wipes that copy;
//! - the right-click menu (Shift+F10, the Menu key) has one row, Paste, which is that same paste. The menu reads
//!   nothing before it runs and never says whether the clipboard holds anything;
//! - the value leaves only through [`SecureInput::take_secret`] / [`SecureInput::take_with`] /
//!   [`SecureInput::take_zeroizing`], which copy it straight into a zeroizing type (an engine [`Secret`], a vault
//!   secret, a `Zeroizing<String>`) and wipe the buffer; "type it again" fields are compared in place
//!   ([`SecureInput::check_again`]) and never leave at all;
//! - on macOS, Secure Keyboard Entry is on while the field has the keyboard focus and its window is the active one
//!   ([`myxterm_kbd_probe::SecureEntry`]: one paired enable/disable per field, released on blur, when the window or
//!   application loses the keyboard, and on drop). Windows and Linux have no equivalent call; nothing is done there.
//!
//! - while focused, a hint under the field says when the keyboard input source is not a Latin layout or Caps Lock
//!   is on (a password typed in Cyrillic, or in capitals, is rejected by the server); typing is never blocked. The
//!   input source is read through [`KeyboardProbe`] when the field gains focus and on every key; Caps Lock from the
//!   window's modifier state.
//!
//! Input methods: the field asks GPUI for no input method (`accepts_text_input` is false: the IME is off on Windows
//! and Wayland, as in a native password field). Where one still composes (macOS, X11), its pre-edit text is never
//! held or drawn; the field shows the keyboard hint and forms refuse to submit until it is committed or dropped
//! ([`SecureInput::input_problem`]). A composition left when the field loses the keyboard is the input method's: it
//! may commit it into whatever has the keyboard next (GPUI has no call to discard it). Composition (Japanese,
//! Chinese, Korean) is not supported in secret fields: use a Latin layout. A replacement the OS asks for anywhere
//! but at the end is dropped, never guessed at, and refused the same way.

use crate::text_input::{self, MenuConfirm, MenuDismiss, MenuDown, MenuNoop, MenuUp, OpenMenu};
use crate::theme::{self, c, color, size};
use crate::{Copy, Paste};
use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    Focusable, KeyDownEvent, Modifiers, ModifiersChangedEvent, Pixels, Point, Subscription,
    UTF16Selection, Window, div, prelude::*, px,
};
use myxterm_kbd_probe::{InputSource, SecureEntry};
use myxterm_l10n::tr;
use myxterm_ssh::Secret;
use std::cell::Cell;
use std::rc::Rc;
use zeroize::{Zeroize, Zeroizing};

/// The field's key context while its menu is open: the menu's keys win over the field's and the form's.
const CONTEXT_WITH_MENU: &str = "SecureInput TextInputMenu"; // l10n: not-ui key context

/// The secret bytes of a field. Plain data, so its wiping is unit-tested without a window.
pub struct SecretBuf {
    /// Wiped on every removal, on clear, take and drop (see `Drop`).
    bytes: Box<[u8]>,
    len: usize,
    #[cfg(test)]
    on_drop: Option<std::sync::Arc<std::sync::Mutex<Option<bool>>>>,
}

impl SecretBuf {
    /// Largest secret a field holds (the vault's `MAX_SECRET`). Typing beyond it is ignored.
    pub const CAPACITY: usize = 1024;

    /// The same for a session token of temporary cloud keys, which has no set length (AWS: "typically less than 4096
    /// bytes"). It is never stored.
    pub const LONG_CAPACITY: usize = 8192;

    pub fn new() -> SecretBuf {
        SecretBuf::with_capacity(SecretBuf::CAPACITY)
    }

    fn with_capacity(bytes: usize) -> SecretBuf {
        SecretBuf {
            bytes: vec![0u8; bytes].into_boxed_slice(),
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
        if self.len + n > self.bytes.len() {
            return false;
        }
        ch.encode_utf8(&mut self.bytes[self.len..self.len + n]);
        self.len += n;
        true
    }

    /// Appends text the OS committed (typed, dictated, injected), character by character with [`Self::push`]'s rules:
    /// control characters are skipped, typing stops at the capacity. Returns whether every character was taken.
    pub fn insert(&mut self, text: &str) -> bool {
        let mut all = true;
        for ch in text.chars() {
            all &= self.push(ch);
        }
        all
    }

    /// Puts committed text in for an OS replacement `range` (UTF-16 units, as the platform gives it). `None` or an
    /// empty range at the end appends; a range that ends at the end (macOS replacing the last characters: the
    /// press-and-hold accent popup, Dictation revising what it typed) removes those characters, zeroing them, then
    /// appends. Any other range is not guessed at: nothing changes and `false` is returned (PR #174 review F1).
    pub fn replace_utf16(&mut self, range: Option<std::ops::Range<usize>>, text: &str) -> bool {
        if let Some(r) = range {
            if r.start > r.end || r.end != self.utf16_len() {
                return false;
            }
            let Some(at) = self.byte_at_utf16(r.start) else {
                return false;
            };
            self.bytes[at..self.len].zeroize();
            self.len = at;
        }
        self.insert(text);
        true
    }

    /// The byte offset of UTF-16 position `pos`, when it falls on a character boundary.
    fn byte_at_utf16(&self, pos: usize) -> Option<usize> {
        let s = std::str::from_utf8(&self.bytes[..self.len]).ok()?;
        let mut units = 0;
        for (i, ch) in s.char_indices() {
            if units == pos {
                return Some(i);
            }
            units += ch.len_utf16();
        }
        (units == pos).then_some(self.len)
    }

    /// Length in UTF-16 code units (the OS text-input system's unit): the caret position, never the characters.
    pub fn utf16_len(&self) -> usize {
        std::str::from_utf8(&self.bytes[..self.len])
            .map_or(0, |s| s.chars().map(char::len_utf16).sum())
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

    fn copy_zeroizing(&self) -> Zeroizing<String> {
        // At once at its full size: growing would leave a part behind.
        let mut s = Zeroizing::new(String::with_capacity(self.len));
        s.push_str(std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default());
        s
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
        // Tests never ask the OS: macOS aborts the process when two test threads call Text Input Sources at once
        // (a focused field in two parallel GPUI tests), and the answer would depend on the machine anyway.
        if cfg!(test) {
            return None;
        }
        myxterm_kbd_probe::current()
    }
}

/// The hint lines under a focused secret field: a non-Latin input source or an input method composing, Caps Lock
/// on. Empty when none. `composing` also covers Linux, which has no input-source probe: an input method's pre-edit
/// text reaching the field is what shows there.
pub fn password_hints(
    source: Option<&InputSource>,
    caps_lock: bool,
    composing: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let non_latin = source.filter(|s| !s.latin);
    if non_latin.is_some() || composing {
        let name = match non_latin.map(|s| s.name.trim()) {
            Some(n) if !n.is_empty() => n,
            Some(_) => tr!(ctx = "keyboard hint", "not a Latin layout"),
            None => tr!(ctx = "keyboard hint", "input method"),
        };
        out.push(tr!(
            "Keyboard: {name} \u{2014} passwords usually need a Latin layout",
            name = name
        ));
    }
    if caps_lock {
        out.push(tr!("Caps Lock is on").to_string());
    }
    out
}

/// Why a "type it again" pair can't be used ([`check_again`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Again {
    /// Nothing was typed in the first field.
    Empty,
    /// The two entries differ (in length or in any character).
    Mismatch,
    /// An input method is composing in one of the fields (its pre-edit text is never typed in), so what the field
    /// holds is not what is on its way (F2 of the PR #174 review).
    Composing,
    /// Text the OS asked to put somewhere other than the end was dropped, so the field may not hold what was typed.
    Dropped,
}

/// What a form says when [`Again::Composing`] refuses it: the field's keyboard hint, and what to do.
pub fn composing_text() -> &'static str {
    tr!(
        "Keyboard: input method \u{2014} passwords need a Latin layout. Nothing was saved: switch to a Latin layout and type it again."
    )
}

/// What a single-entry form (sign-in card, RDP card) says for [`SecureInput::input_problem`].
pub fn problem_text(why: Again) -> &'static str {
    match why {
        Again::Dropped => dropped_text(),
        _ => composing_text(),
    }
}

/// What a form says when [`Again::Dropped`] refuses it.
pub fn dropped_text() -> &'static str {
    tr!("Some of what was typed couldn't be put into the field. Nothing was saved: type it again.")
}

/// The one rule of every "type it again" pair (credential form, Change password, the Change saved password sheet,
/// key generation): the first entry is not empty and the second is byte-for-byte the same. Compared in place.
pub fn check_again(secret: &SecretBuf, again: &SecretBuf) -> Result<(), Again> {
    if secret.is_empty() {
        Err(Again::Empty)
    } else if !secret.same_as(again) {
        Err(Again::Mismatch)
    } else {
        Ok(())
    }
}

/// What a key-down does in a secret field ([`secret_key`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKey {
    /// Enter, Escape, Tab: the card or form around the field acts on them (submit, cancel, next field).
    Card,
    /// Removes the last character.
    Backspace,
    /// Option/Alt/Ctrl/Cmd+Backspace (word / line delete): the whole secret.
    ClearAll,
    /// Ctrl+V on Windows and Linux (Cmd+V on macOS is the app's Paste action).
    Paste,
    /// Not handled here. A printable key's characters arrive as committed text through the OS text-input system
    /// (`replace_text_in_range`), never from the key-down's `key_char`; a chord is the app's.
    Text,
}

/// BUG-088: the key-down decision of a secret field. No key-down types a character: on macOS GPUI's `key_char` comes
/// from the physical key code, not from the event's text, so text injected without a matching key (Dictation, Text
/// Replacement, automation) read as "a" per character. The OS delivers the real characters as committed text.
pub fn secret_key(key: &str, m: &Modifiers, mac: bool) -> SecretKey {
    match key {
        "enter" | "escape" | "tab" => SecretKey::Card,
        "backspace" if m.alt || m.platform || m.control => SecretKey::ClearAll,
        "backspace" => SecretKey::Backspace,
        "v" if !mac && m.control && !m.alt => SecretKey::Paste,
        _ => SecretKey::Text,
    }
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
    /// Focus, blur and window-activation listeners, registered at the first frame (they need the window), and the
    /// window they are bound to. A field drawn by another window (its tab moved, issue #342, audit row 6) binds them
    /// again there, so Secure Keyboard Entry follows the window that shows it.
    watch: Option<([Subscription; 3], gpui::AnyWindowHandle)>,
    /// Where the field was drawn in the last frame, for a form that scrolls its focused field into view.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// An input method has pre-edit text for this field (never held here): shown as the keyboard hint, and a form
    /// refuses to submit until it is committed or dropped. Cleared by a commit, by unmark and on blur.
    composing: bool,
    /// Committed text came for a replacement range other than the end and was dropped (never guessed at).
    dropped: bool,
    /// Accessible name and description, for a field whose meaning isn't in its placeholder (a keyboard-interactive
    /// answer, BUG-180): (name, description).
    a11y: Option<(gpui::SharedString, gpui::SharedString)>,
    /// Where the menu is open (window coordinates). The keyboard stays in the field meanwhile.
    menu: Option<Point<Pixels>>,
    /// The key that ran or closed the menu is still down. Its repeats (X11 sends them as fresh presses, and forms take
    /// Escape's anywhere) must not submit, cancel or type: the menu's keys stay the field's until the release.
    menu_key_down: bool,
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
            focus: cx.focus_handle().tab_stop(true),
            placeholder,
            probe: Rc::new(SystemKeyboard),
            source: None,
            was_focused: false,
            secure: SecureEntry::system(),
            watch: None,
            bounds: Rc::new(Cell::new(None)),
            composing: false,
            dropped: false,
            a11y: None,
            menu: None,
            menu_key_down: false,
        }
    }

    /// A field for a session token ([`SecretBuf::LONG_CAPACITY`]).
    pub fn long(mut self) -> Self {
        self.buf = SecretBuf::with_capacity(SecretBuf::LONG_CAPACITY);
        self
    }

    /// The name a screen reader says for this field, and a description it reads after it. The value is never exposed.
    pub fn accessible(
        mut self,
        name: impl Into<gpui::SharedString>,
        description: impl Into<gpui::SharedString>,
    ) -> Self {
        self.a11y = Some((name.into(), description.into()));
        self
    }

    /// Follows the field's focus and its window's activation for Secure Keyboard Entry. The frame alone is not
    /// enough: a field that is hidden or whose window goes to the background may not be drawn again.
    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) -> [Subscription; 3] {
        let focus = self.focus.clone();
        [
            cx.on_focus(&focus, window, |this, window, _| {
                this.secure.set(true, window.is_window_active());
            }),
            cx.on_blur(&focus, window, |this, _, cx| {
                this.secure.set_focused(false);
                // Here too, not only when drawn: a hidden tab isn't drawn and would come back with its menu.
                this.close_menu(cx);
                this.release_menu_key(cx);
                // A composition left behind is the input method's; this field takes nothing more of it (a commit
                // to a field without the keyboard is dropped).
                if this.composing {
                    this.composing = false;
                    cx.notify();
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.secure.set_window_active(window.is_window_active());
                if !window.is_window_active() {
                    // The release may go to another window.
                    this.release_menu_key(cx);
                }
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
        self.dropped = false;
        self.buf.take()
    }

    /// Lends the value once to `into` (which copies it straight into a zeroizing type) and wipes the field.
    pub fn take_with<T>(&mut self, cx: &mut Context<Self>, into: impl FnOnce(&str) -> T) -> T {
        cx.notify();
        self.dropped = false;
        self.buf.take_with(into)
    }

    /// A copy that wipes itself; the field keeps its value. Only for a password that one attempt needs twice (a Remote
    /// Desktop Gateway, then the computer): whoever calls it wipes the field afterwards.
    pub(crate) fn copy_zeroizing(&self) -> Zeroizing<String> {
        self.buf.copy_zeroizing()
    }

    /// Moves the value out as a zeroizing string (what key generation takes) and wipes the field.
    pub fn take_zeroizing(&mut self, cx: &mut Context<Self>) -> Zeroizing<String> {
        self.take_with(cx, |s| Zeroizing::new(String::from(s)))
    }

    /// Puts `text`, which the app read for the user (a setup link from a picture), in place of what was typed. `false`:
    /// it doesn't fit, and the field is empty.
    pub(crate) fn fill(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        self.buf.clear();
        self.dropped = false;
        let whole = self.buf.insert(text);
        if !whole {
            self.buf.clear();
        }
        cx.notify();
        whole
    }

    #[cfg(test)]
    pub(crate) fn set_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buf.clear();
        self.buf.insert(text);
        cx.notify();
    }

    /// Wipes the field (a closed or cancelled form).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.buf.clear();
        self.dropped = false;
        cx.notify();
    }

    /// Why what the field holds can't be used as it is, whatever it holds: an input method is composing, or text
    /// was dropped. A single-entry form (sign-in card, RDP card) refuses with it; pairs go through
    /// [`Self::check_again`].
    pub fn input_problem(&self) -> Option<Again> {
        if self.composing {
            Some(Again::Composing)
        } else if self.dropped {
            Some(Again::Dropped)
        } else {
            None
        }
    }

    /// Number of characters typed (a minimum-length rule). Never the characters themselves.
    pub fn char_count(&self) -> usize {
        self.buf.chars()
    }

    /// Number of bytes typed (UTF-8), for a byte limit such as VNC's 8. Never the bytes themselves.
    pub fn byte_count(&self) -> usize {
        self.buf.len
    }

    /// [`check_again`] with `again` as the second entry: not empty, and the same value; and neither field has an
    /// [`Self::input_problem`].
    pub fn check_again(&self, again: &SecureInput) -> Result<(), Again> {
        if let Some(why) = self.input_problem().or(again.input_problem()) {
            return Err(why);
        }
        check_again(&self.buf, &again.buf)
    }

    /// Opens the menu; the field keeps the keyboard (Secure Keyboard Entry stays on), its key context names the menu.
    fn open_menu_at(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Some(at);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Shift+F10, the Menu key: below the field's left edge. A second press closes it.
    fn toggle_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            return self.close_menu(cx);
        }
        let at = (self.bounds.get()).map(|b| gpui::point(b.left(), b.bottom()));
        self.open_menu_at(at.unwrap_or_default(), window, cx);
    }

    /// A key of the menu: runs its row (`paste`) or closes it. A repeat of that key finds no menu and does nothing.
    fn menu_key(&mut self, paste: bool, cx: &mut Context<Self>) {
        if self.menu.is_none() {
            return;
        }
        self.menu_key_down = true;
        if paste {
            self.paste_clipboard(cx);
        } else {
            self.close_menu(cx);
        }
    }

    /// The menu's keys are the form's again.
    fn release_menu_key(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.menu_key_down) {
            cx.notify();
        }
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if crate::held_key::rests(cx) {
            return;
        }
        let item = cx.read_from_clipboard();
        self.paste_item(item, cx);
    }

    /// Pastes the first line of `item`'s text; the copy read from it is wiped.
    fn paste_item(&mut self, item: Option<ClipboardItem>, cx: &mut Context<Self>) {
        // From the menu's row, or another way under an open menu.
        self.close_menu(cx);
        let Some(mut text) = item.and_then(|i| i.text()) else {
            return;
        };
        for ch in text.lines().next().unwrap_or("").chars() {
            if !self.buf.push(ch) {
                // Half a secret would only be refused by the server: the form says it instead.
                self.dropped = true;
                break;
            }
        }
        // The clipboard keeps its own copy; ours is wiped.
        text.zeroize();
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A layout switch is seen by the next key (the OS keeps its switch shortcut to itself).
        let before = self.source.clone();
        self.probe_source();
        if self.source != before {
            cx.notify();
        }
        let k = &ev.keystroke;
        // The Menu key: its name differs by OS and it has no binding.
        if !k.modifiers.modified() && matches!(k.key.as_str(), "menu" | "contextmenu" | "apps") {
            self.toggle_menu(window, cx);
            cx.stop_propagation();
            return;
        }
        // Under the menu no key acts on the form or the value. The plain ones are its bindings; here come the rest
        // (Shift+Enter submits a card, Ctrl+Backspace wipes the field).
        if (self.menu.is_some() || self.menu_key_down)
            && matches!(
                k.key.as_str(),
                "enter" | "escape" | "tab" | "backspace" | "delete" | "pageup" | "pagedown"
            )
        {
            cx.stop_propagation();
            return;
        }
        match secret_key(&k.key, &k.modifiers, cfg!(target_os = "macos")) {
            // Printable keys (AltGr text on Windows/Linux too) come back as committed text: the key-down must go on
            // unhandled for the OS to deliver it. Chords are the app's; Enter, Escape and Tab the card's.
            SecretKey::Card | SecretKey::Text => return,
            SecretKey::Backspace => self.buf.backspace(),
            SecretKey::ClearAll => self.buf.clear(),
            SecretKey::Paste => self.paste_clipboard(cx),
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
        // A field that lost the keyboard has no menu.
        if !focused {
            self.menu = None;
        }
        let menu = self.menu.map(|at| {
            let row = text_input::menu_row(
                "secure-input-paste",
                tr!(ctx = "text field menu", "Paste"),
                crate::platform::key("⌘V", "Ctrl+V"),
                true,
                true,
            )
            .on_click(cx.listener(|this, _, _, cx| this.paste_clipboard(cx)));
            let panel = text_input::menu_panel()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .child(row);
            text_input::menu_layer(at, panel)
        });
        let here = window.window_handle();
        if self.watch.as_ref().is_none_or(|(_, w)| *w != here) {
            self.watch = Some((self.watch(window, cx), here));
        }
        // A focused field being drawn is in the window; the listeners above cover the frames that don't come.
        self.secure.set(focused, window.is_window_active());
        let hints = if focused {
            password_hints(self.source.as_ref(), window.capslock().on, self.composing)
        } else {
            Vec::new()
        };
        let hints = if focused && self.dropped {
            let mut h = hints;
            h.push(dropped_text().to_string());
            h
        } else {
            hints
        };
        let n = self.buf.chars();
        let shown: String = if self.buf.is_empty() {
            String::new()
        } else {
            "•".repeat(n.min(64))
        };
        let field = div()
            .id("secure-input")
            .when_some(self.a11y.clone(), |d, (name, description)| {
                d.role(gpui::Role::PasswordInput)
                    .aria_label(name)
                    .aria_description(description)
            })
            .key_context(if self.menu.is_some() || self.menu_key_down {
                CONTEXT_WITH_MENU
            } else {
                "SecureInput"
            })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(|this, _, _, cx| this.release_menu_key(cx)))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste_clipboard(cx)))
            .on_action(cx.listener(|_, _: &Copy, _, _| {})) // never copies
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| this.toggle_menu(window, cx)))
            .on_action(cx.listener(|this, _: &MenuConfirm, _, cx| this.menu_key(true, cx)))
            .on_action(cx.listener(|this, _: &MenuDismiss, _, cx| this.menu_key(false, cx)))
            // One row: the arrows and the editing keys do nothing under it.
            .on_action(cx.listener(|_, _: &MenuUp, _, _| {}))
            .on_action(cx.listener(|_, _: &MenuDown, _, _| {}))
            .on_action(cx.listener(|_, _: &MenuNoop, _, _| {}))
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
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| {
                    // Not the pane's own right click (its menu, or a paste into the terminal).
                    cx.stop_propagation();
                    this.open_menu_at(ev.position, window, cx);
                }),
            )
            // GPUI does that by itself, but not on a card (`chrome::left_only`).
            .on_mouse_down(
                gpui::MouseButton::Middle,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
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
                let (focus, input) = (self.focus.clone(), cx.entity());
                gpui::canvas(
                    {
                        let focus = focus.clone();
                        move |b, window, _| {
                            bounds.set(Some(b));
                            crate::reveal::field(&focus, b, window);
                        }
                    },
                    // Typed characters arrive here as the OS commits them (BUG-088); only while focused.
                    move |b, _, window, cx| {
                        myxterm_ui_scale::handle_input(
                            window,
                            &focus,
                            ElementInputHandler::new(b, input),
                            cx,
                        )
                    },
                )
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
            })
            .children(menu);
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

/// The OS text-input system's side of the field (BUG-088). It may put committed text in, nothing else: the value is
/// never handed back (`text_for_range` is `None`, so input methods and accessibility clients can't read it), and
/// composition is refused (pre-edit text is never held). Only the caret position (the length, already shown as
/// bullets) is told.
impl EntityInputHandler for SecureInput {
    fn text_for_range(
        &mut self,
        _range: std::ops::Range<usize>,
        _adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.buf.utf16_len();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.composing {
            self.composing = false;
            cx.notify();
        }
    }

    fn paste(&mut self, item: ClipboardItem, _window: &mut Window, cx: &mut Context<Self>) {
        // The field's own paste: the first line only, its copy wiped.
        self.paste_item(Some(item), cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus.is_focused(window) || crate::held_key::rests(cx) {
            return;
        }
        // A commit ends any composition. A replacement anywhere but the end is never guessed at (review F1).
        self.composing = false;
        // macOS offers Space to some input sources before the menu's binding: it is still the menu's key.
        if text == " " && (self.menu.is_some() || self.menu_key_down) {
            return self.menu_key(true, cx);
        }
        // Typing under an open menu closes it and types.
        self.menu = None;
        if !self.buf.replace_utf16(range, text) {
            self.dropped = true;
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Composition is refused: the pre-edit text is never held, only that there is some (the keyboard hint, and
        // forms refuse to submit until it is committed or dropped).
        let composing = !new_text.is_empty() && self.focus.is_focused(window);
        if composing != self.composing {
            self.composing = composing;
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    /// Like a native password field, no input method (review F4). GPUI reads this as "turn the IME off" on Windows
    /// (the IME context is detached; WM_CHAR still brings typed and AltGr characters) and on Wayland (no
    /// text-input-v3; GPUI composes dead keys itself). macOS has no such switch in GPUI: an active input method
    /// still composes there, which the field refuses (`composing`). X11 (XIM) is not switched either.
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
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
        assert_eq!(field_fill(Theme::Graphite), color::APP);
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
            password_hints(russian.input_source().as_ref(), false, false),
            vec!["Keyboard: Русская \u{2014} passwords usually need a Latin layout".to_string()]
        );
        assert_eq!(
            password_hints(russian.input_source().as_ref(), true, false),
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
            assert!(password_hints(probe.input_source().as_ref(), false, false).is_empty());
            assert_eq!(
                password_hints(probe.input_source().as_ref(), true, false),
                vec!["Caps Lock is on".to_string()]
            );
        }
        // A nameless non-Latin source still says why.
        assert_eq!(
            password_hints(src(" ", false).as_ref(), false, false),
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
                "vnc_view.rs",
                include_str!("vnc_view.rs"),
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
            "self.watch.as_ref().is_none_or(|(_, w)| *w != here)",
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

    fn typed(text: &str) -> SecretBuf {
        let mut b = SecretBuf::new();
        assert!(b.insert(text));
        b
    }

    /// BUG-088: "qa-test-three" and "qa-test-thrXX" (same length) were saved as a match on macOS. The characters
    /// were taken from each key-down's `key_char`, which GPUI's macOS backend derives from the physical key code; text
    /// typed by Dictation, Text Replacement or automation comes as Unicode key events with key code 0, so every
    /// character read as "a" and the two entries were equal. Now no key-down types anything: printable keys are left
    /// to the OS, whose committed text is what the field holds.
    #[test]
    fn no_key_down_types_a_character() {
        let none = Modifiers::none();
        let shift = Modifiers::shift();
        let option = Modifiers {
            alt: true,
            ..Modifiers::none()
        };
        let altgr = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::none()
        };
        for mac in [true, false] {
            // What macOS reports for every character of synthetic text (key code 0), and ordinary keys.
            for key in ["a", "q", "x", "-", "space", "3", "\u{e9}"] {
                for m in [&none, &shift, &option] {
                    assert_eq!(secret_key(key, m, mac), SecretKey::Text, "{key} {m:?}");
                }
            }
            // AltGr text on Windows/Linux (@, €) comes as committed text too.
            assert_eq!(secret_key("q", &altgr, mac), SecretKey::Text);
            assert_eq!(secret_key("enter", &none, mac), SecretKey::Card);
            assert_eq!(secret_key("escape", &none, mac), SecretKey::Card);
            assert_eq!(secret_key("tab", &shift, mac), SecretKey::Card);
            assert_eq!(secret_key("backspace", &none, mac), SecretKey::Backspace);
            assert_eq!(secret_key("backspace", &option, mac), SecretKey::ClearAll);
        }
        let ctrl = Modifiers::control();
        assert_eq!(secret_key("v", &ctrl, false), SecretKey::Paste);
        assert_eq!(
            secret_key("v", &ctrl, true),
            SecretKey::Text,
            "Cmd+V is the Paste action on macOS"
        );
        // The key-down handler follows this decision and nothing else: it never reads `key_char`.
        let body = include_str!("secure_input.rs");
        let start = body.find("fn key_down(&mut self").unwrap();
        let end = start + body[start..].find("\n    }\n").unwrap();
        let key_down = &body[start..end];
        assert!(key_down.contains("secret_key(&k.key, &k.modifiers"));
        assert!(!key_down.contains("key_char"), "{key_down}");
    }

    #[test]
    fn committed_text_is_what_the_field_holds() {
        // The two entries of the report, as the OS commits them: not the same, whatever their length.
        let (a, b) = (typed("qa-test-three"), typed("qa-test-thrXX"));
        assert_eq!(a.chars(), b.chars());
        assert!(!a.same_as(&b));
        assert_eq!(check_again(&a, &b), Err(Again::Mismatch));
        assert_eq!(check_again(&a, &typed("qa-test-three")), Ok(()));
        // Dictation and the emoji picker commit several characters at once; non-ASCII stays as typed.
        let mut c = typed("p\u{e4}ss");
        assert!(c.insert(" w\u{f6}rd \u{1f511}"));
        assert_eq!(c.take().expose(), "p\u{e4}ss w\u{f6}rd \u{1f511}");
        // Control characters in committed text are skipped (a newline from dictation, Enter's "\r" on Windows).
        let mut d = SecretBuf::new();
        assert!(!d.insert("ab\r\nc\t"));
        assert_eq!(d.take().expose(), "abc");
        // The caret position told to the OS is the UTF-16 length, nothing else.
        assert_eq!(typed("ab\u{1f511}").utf16_len(), 4);
        assert_eq!(SecretBuf::new().utf16_len(), 0);
    }

    #[test]
    fn type_it_again_refuses_an_empty_first_entry_and_any_difference() {
        let empty = SecretBuf::new();
        assert_eq!(check_again(&empty, &empty), Err(Again::Empty));
        assert_eq!(check_again(&empty, &typed("x")), Err(Again::Empty));
        let pw = typed("qa-test-three");
        assert_eq!(check_again(&pw, &empty), Err(Again::Mismatch));
        for other in [
            "qa-test-thre",
            "qa-test-threee",
            "QA-test-three",
            "qa-test-thre\u{e9}",
        ] {
            assert_eq!(
                check_again(&pw, &typed(other)),
                Err(Again::Mismatch),
                "{other}"
            );
        }
        assert_eq!(check_again(&pw, &typed("qa-test-three")), Ok(()));
    }

    /// The OS text-input side never hands the value back and never holds pre-edit text.
    #[test]
    fn the_input_handler_reads_nothing_back_and_refuses_composition() {
        let src = include_str!("secure_input.rs");
        let start = src.find("impl EntityInputHandler for SecureInput").unwrap();
        let end = start + src[start..].find("#[cfg(test)]").unwrap();
        let handler = &src[start..end];
        let text_for_range = &handler[handler.find("fn text_for_range").unwrap()..];
        let text_for_range =
            &text_for_range[..text_for_range.find("fn selected_text_range").unwrap()];
        assert!(text_for_range.contains("None") && !text_for_range.contains("buf"));
        let mark = &handler[handler.find("fn replace_and_mark_text_in_range").unwrap()..];
        let mark = &mark[..mark.find("fn bounds_for_range").unwrap()];
        assert!(!mark.contains("buf"), "composition is never typed in");
        assert!(!handler.contains("String::from") && !handler.contains("to_string()"));
    }

    /// PR #174 review F1: a replacement range that ends at the end replaces those characters (the macOS accent
    /// popup replacing the held "e" with "é"); any other range is refused and changes nothing, never appended.
    #[test]
    fn a_replacement_at_the_end_replaces_and_any_other_range_is_refused() {
        // The accent popup: "pass" + held "e", then "é" for the last character.
        let mut b = typed("passe");
        assert!(b.replace_utf16(Some(4..5), "\u{e9}"));
        assert!(
            b.raw()[b.len..].iter().all(|x| *x == 0),
            "the replaced e is wiped"
        );
        assert_eq!(b.take().expose(), "pass\u{e9}");
        // An empty range at the end, and no range, append.
        let mut b = typed("ab");
        assert!(b.replace_utf16(Some(2..2), "c"));
        assert!(b.replace_utf16(None, "d"));
        assert_eq!(b.take().expose(), "abcd");
        // Dictation revising its last two words: the whole tail goes, zeroed, then the new text.
        let mut b = typed("pw one two");
        assert!(b.replace_utf16(Some(3..10), "1 2"));
        assert!(
            b.raw()[b.len..].iter().all(|x| *x == 0),
            "the old tail is wiped"
        );
        assert_eq!(b.take().expose(), "pw 1 2");
        // UTF-16 positions: the key emoji is two units.
        let mut b = typed("a\u{1f511}b");
        assert!(b.replace_utf16(Some(3..4), "c"));
        assert_eq!(b.take().expose(), "a\u{1f511}c");
        // Refused, nothing changes: a range not at the end, past the end, reversed, or inside a character.
        #[allow(clippy::reversed_empty_ranges)] // a reversed range on purpose
        let refused = [0..1, 1..2, 0..9, 3..2, 2..4];
        for r in refused {
            let mut b = typed("a\u{1f511}b");
            assert!(!b.replace_utf16(Some(r.clone()), "X"), "{r:?}");
            assert_eq!(b.take().expose(), "a\u{1f511}b", "{r:?}");
        }
    }

    /// Review F2: while an input method composes, the field shows the keyboard hint (on every OS, Linux included,
    /// where no input source is probed) and a pair or a single entry is refused with the composing reason first.
    #[test]
    fn composing_shows_the_keyboard_hint_and_refuses() {
        assert_eq!(
            password_hints(None, false, true),
            vec![
                "Keyboard: input method \u{2014} passwords usually need a Latin layout".to_string()
            ]
        );
        // A probed non-Latin source keeps its own name; one hint line, not two.
        assert_eq!(
            password_hints(src("Hiragana", false).as_ref(), false, true),
            vec!["Keyboard: Hiragana \u{2014} passwords usually need a Latin layout".to_string()]
        );
        assert!(password_hints(src("U.S.", true).as_ref(), false, false).is_empty());
        assert!(
            composing_text().contains("Latin layout")
                && composing_text().contains("Nothing was saved")
        );
        assert!(dropped_text().contains("Nothing was saved"));
        // The handler: pre-edit sets the flag only (never the buffer), a commit or unmark clears it, a commit for a
        // range it can't apply marks the field; `check_again` and `input_problem` refuse on either.
        let src = include_str!("secure_input.rs");
        let code = &src[..src.find("mod tests {").unwrap()];
        let mark = &code[code.find("fn replace_and_mark_text_in_range").unwrap()..];
        let mark = &mark[..mark.find("fn bounds_for_range").unwrap()];
        assert!(mark.contains("self.composing = composing") && !mark.contains("buf"));
        let commit = &code[code.find("fn replace_text_in_range(").unwrap()..];
        let commit = &commit[..commit.find("fn replace_and_mark_text_in_range").unwrap()];
        assert!(commit.contains("self.composing = false;"));
        assert!(commit.contains("if !self.buf.replace_utf16(range, text)"));
        assert!(commit.contains("self.dropped = true;"));
        let pair = &code[code
            .find("pub fn check_again(&self, again: &SecureInput)")
            .unwrap()..];
        assert!(
            pair[..pair.find("\n    }\n").unwrap()]
                .contains("self.input_problem().or(again.input_problem())")
        );
        let blur = &code[code.find("cx.on_blur(&focus, window").unwrap()..];
        assert!(blur[..blur.find("}),").unwrap()].contains("this.composing = false;"));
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
        let mut long = SecretBuf::with_capacity(SecretBuf::LONG_CAPACITY);
        assert!(long.insert(&"x".repeat(SecretBuf::LONG_CAPACITY)));
        assert!(!long.push('x'));
    }
}

#[cfg(test)]
mod menu_tests {
    use super::*;
    use gpui::{Entity, MouseButton, TestAppContext, VisualTestContext};

    /// A card around the field: what its keys and right clicks reach.
    struct Card {
        field: Entity<SecureInput>,
        other: FocusHandle,
        reached: Rc<Cell<(usize, usize)>>,
    }
    impl Render for Card {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (keys, clicks) = (self.reached.clone(), self.reached.clone());
            div()
                .size_full()
                .p(px(20.0))
                .capture_any_mouse_down(|ev, window, _| {
                    crate::remote_view::chrome::left_only(ev, window)
                })
                .on_key_down(move |ev: &KeyDownEvent, _, _| {
                    // Every named key: what a card, or a list around it, could act on.
                    if ev.keystroke.key.chars().count() > 1 {
                        keys.set((keys.get().0 + 1, keys.get().1));
                    }
                })
                .on_mouse_down(MouseButton::Right, move |_, _, _| {
                    clicks.set((clicks.get().0, clicks.get().1 + 1));
                })
                .child(div().track_focus(&self.other).size(px(10.0)))
                .child(div().w(px(300.0)).child(self.field.clone()))
        }
    }

    type Reached = Rc<Cell<(usize, usize)>>;

    fn card(
        cx: &mut TestAppContext,
    ) -> (
        Entity<SecureInput>,
        FocusHandle,
        Reached,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings_for(crate::platform::IS_MAC));
            cx.bind_keys(text_input::key_bindings());
        });
        let reached = Reached::default();
        let seen = reached.clone();
        let (card, cx) = cx.add_window_view(move |window, cx| {
            let field = cx.new(|cx| SecureInput::new("Password", cx));
            window.focus(&field.focus_handle(cx), cx);
            Card {
                field,
                other: cx.focus_handle(),
                reached: seen,
            }
        });
        cx.simulate_resize(gpui::size(px(600.0), px(400.0)));
        cx.run_until_parked();
        let (field, other) = card.read_with(cx, |c, _| (c.field.clone(), c.other.clone()));
        (field, other, reached, cx)
    }

    fn right_click(field: &Entity<SecureInput>, cx: &mut VisualTestContext) {
        let b = field.read_with(cx, |f, _| f.painted_bounds().expect("drawn"));
        cx.simulate_mouse_down(b.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(b.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
    }

    fn open(field: &Entity<SecureInput>, cx: &mut VisualTestContext) -> bool {
        field.read_with(cx, |f, _| f.menu.is_some())
    }

    fn value(field: &Entity<SecureInput>, cx: &mut VisualTestContext) -> Zeroizing<String> {
        field.read_with(cx, |f, _| f.copy_zeroizing())
    }

    /// A right click opens the menu, its row pastes the first line, and the click is not the pane's.
    #[gpui::test]
    fn a_right_click_pastes_from_the_menu(cx: &mut TestAppContext) {
        let (field, _, reached, cx) = card(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("pa ss\nsecond line".into()));
        right_click(&field, cx);
        assert!(open(&field, cx));
        assert!(value(&field, cx).is_empty(), "opening it pastes nothing");
        let row = cx.debug_bounds("secure-input-paste").expect("the row");
        cx.simulate_click(row.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(!open(&field, cx));
        assert_eq!(value(&field, cx).as_str(), "pa ss");
        assert_eq!(reached.get(), (0, 0));
        cx.update(|window, cx| assert!(field.read(cx).focus.is_focused(window)));
    }

    /// The middle button gives the field the keyboard, also on a card, and does nothing else.
    #[gpui::test]
    fn a_middle_click_focuses_the_field(cx: &mut TestAppContext) {
        let (field, other, _, cx) = card(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("pass".into()));
        cx.update(|window, cx| window.focus(&other, cx));
        cx.run_until_parked();
        let b = field.read_with(cx, |f, _| f.painted_bounds().expect("drawn"));
        cx.simulate_mouse_down(b.center(), MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(b.center(), MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| assert!(field.read(cx).focus.is_focused(window)));
        assert!(!open(&field, cx) && value(&field, cx).is_empty());
    }

    fn release(cx: &mut VisualTestContext) {
        let keystroke = gpui::Keystroke::parse("a").expect("a key");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    /// Shift+F10 opens it; Escape closes the menu and not the card; Enter and Space paste and don't submit. No key under the
    /// open menu reaches the card or changes the value, with modifiers or without.
    #[gpui::test]
    fn the_menus_keys_never_reach_the_card(cx: &mut TestAppContext) {
        let (field, _, reached, cx) = card(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("+1".into()));
        cx.simulate_input("ab");
        cx.simulate_keystrokes("shift-f10");
        assert!(open(&field, cx));
        cx.simulate_keystrokes(
            "tab shift-tab up down left right home end backspace delete pageup pagedown \
             shift-enter ctrl-enter shift-escape ctrl-backspace alt-backspace cmd-backspace",
        );
        assert!(open(&field, cx), "still open");
        assert_eq!(value(&field, cx).as_str(), "ab");
        cx.simulate_keystrokes("escape");
        release(cx);
        assert!(!open(&field, cx));
        assert_eq!(value(&field, cx).as_str(), "ab");
        for (key, now) in [("enter", "ab+1"), ("space", "ab+1+1")] {
            cx.simulate_keystrokes("shift-f10");
            cx.simulate_keystrokes(key);
            release(cx);
            assert!(!open(&field, cx), "{key}");
            assert_eq!(value(&field, cx).as_str(), now, "{key}");
        }
        assert_eq!(reached.get().0, 0, "nothing was submitted or cancelled");
        cx.simulate_keystrokes("shift-f10 shift-f10");
        release(cx);
        assert!(!open(&field, cx), "and closes it");
        cx.simulate_keystrokes("enter backspace");
        assert_eq!(reached.get().0, 1, "the card's again");
        assert_eq!(value(&field, cx).as_str(), "ab+1+");
    }

    /// The key that ran or closed the menu is held: its repeats, sent as fresh presses, do nothing until it is released.
    #[gpui::test]
    fn a_held_menu_key_does_not_act_on_the_card(cx: &mut TestAppContext) {
        let (field, _, reached, cx) = card(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("pw".into()));
        for (keys, now) in [
            ("enter enter enter", "pw"),
            ("space space space", "pwpw"),
            ("escape escape escape", "pwpw"),
        ] {
            cx.simulate_keystrokes("shift-f10");
            cx.simulate_keystrokes(keys);
            assert_eq!(value(&field, cx).as_str(), now, "{keys}");
            assert_eq!(reached.get().0, 0, "{keys}");
            release(cx);
        }
        cx.simulate_keystrokes("escape");
        assert_eq!(reached.get().0, 1);
    }

    /// Typing under the open menu types; a field that loses the keyboard has no menu.
    #[gpui::test]
    fn typing_and_blur_close_the_menu(cx: &mut TestAppContext) {
        let (field, other, _, cx) = card(cx);
        right_click(&field, cx);
        cx.simulate_input("x");
        assert!(!open(&field, cx));
        assert_eq!(value(&field, cx).as_str(), "x");
        right_click(&field, cx);
        assert!(open(&field, cx));
        cx.update(|window, cx| window.focus(&other, cx));
        cx.run_until_parked();
        assert!(!open(&field, cx));
    }
}
