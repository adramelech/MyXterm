//! Local keyboard and mouse → VNC input (pure, unit-tested; the VNC pane calls it). ADR-0014 points 11 and 15.
//!
//! The pane-facing calls are the RDP tab's (`myxterm_rdp::input`), so one pane drives both protocols the same way:
//! GPUI gives a key *name* and the typed text, not a physical key code. What differs is the output: VNC sends X11
//! **keysyms**, which name the character or key rather than a key position, so no keyboard layout is assumed:
//!
//! - Text without Ctrl/Alt/Cmd (and AltGr text: Ctrl+Alt with a printable character) is left by the pane to the OS
//!   text-input system ([`is_text_key`]); what it commits ([`Keyboard::text`]) goes character by character as the
//!   character's keysym: Latin-1 characters as themselves, letters with an older keysym (Cyrillic, Greek, Latin-2)
//!   as that one, everything else as a Unicode keysym (`0x0100_0000 + code point`), which current servers (TigerVNC, x11vnc, wayvnc, QEMU) map to a key themselves. Shift stays as
//!   the user holds it; Ctrl, Alt and Cmd are released first, so text is never read as a chord.
//! - Named keys (Enter, Tab, arrows, F-keys) and every chord with Ctrl, Alt or Cmd go as the key's keysym with the
//!   local modifiers held. A chord on a letter uses the lower-case letter (`Ctrl+c`), as X clients expect.
//! - Non-modifier keys are sent as press + release at key-down (local auto-repeat sends more key-downs), so a
//!   missed key-up can never leave a key stuck on the server. Modifiers follow the local state and are released on
//!   focus loss ([`Keyboard::release_all`], which also asks the helper to release everything it holds).
//! - A key-down the platform swallowed before the pane saw it still gets its press at the key-up, as for RDP.
//! - Cmd (macOS) / Windows key → `Super_L`.
//!
//! Mouse: absolute positions in remote pixels (mapped through the fit of the desktop in the pane, as for RDP), a
//! button mask (bit 0 left, 1 middle, 2 right), and the wheel as press + release of buttons 4/5 (vertical) and
//! 6/7 (horizontal), one pair per notch.

use crate::keysyms::OLD;
use crate::proto::Command;
pub use myxterm_remote_display::fit::Fit;

pub use myxterm_remote_display::input::Mods;

/// X11 keysyms MyXterm sends (`X11/keysymdef.h`).
pub mod keysym {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const INSERT: u32 = 0xff63;
    pub const MENU: u32 = 0xff67;
    pub const F1: u32 = 0xffbe;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CAPS_LOCK: u32 = 0xffe5;
    pub const ALT_L: u32 = 0xffe9;
    pub const SUPER_L: u32 = 0xffeb;
    pub const DELETE: u32 = 0xffff;
    /// Unicode keysyms: this plus the code point.
    pub const UNICODE: u32 = 0x0100_0000;
}

/// The keysym for a character: Latin-1 as itself, a letter with a keysym of its own as that ([`crate::keysyms`]),
/// anything else as a Unicode keysym. `None` for control characters.
pub fn char_keysym(ch: char) -> Option<u32> {
    if ch.is_control() {
        return None;
    }
    let cp = u32::from(ch);
    Some(match cp {
        0x20..=0x7e | 0xa0..=0xff => cp,
        _ => match OLD.binary_search_by_key(&ch, |(c, _)| *c) {
            Ok(i) => u32::from(OLD[i].1),
            Err(_) => keysym::UNICODE | cp,
        },
    })
}

/// The keysym for a GPUI key name: a named key, or the one character it names.
pub fn keysym(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        return char_keysym(ch);
    }
    use keysym::*;
    Some(match key {
        "escape" => ESCAPE,
        "backspace" => BACKSPACE,
        "tab" => TAB,
        "enter" => RETURN,
        "space" => 0x20,
        "capslock" => CAPS_LOCK,
        "home" => HOME,
        "up" => UP,
        "pageup" => PAGE_UP,
        "left" => LEFT,
        "right" => RIGHT,
        "end" => END,
        "down" => DOWN,
        "pagedown" => PAGE_DOWN,
        "insert" => INSERT,
        "delete" => DELETE,
        "menu" => MENU,
        f if f.len() > 1 && f.starts_with('f') => {
            let n: u32 = f[1..].parse().ok()?;
            if !(1..=24).contains(&n) {
                return None;
            }
            F1 + n - 1
        }
        _ => return None,
    })
}

/// The text a key-down would type, if it is text: one or more printable characters.
fn printable(key_char: Option<&str>) -> Option<&str> {
    let t = key_char?;
    (!t.is_empty() && t.chars().all(|c| !c.is_control())).then_some(t)
}

/// Keys that produce text but go as keys, so chords and repeat behave like keys.
const NAMED_TEXT_KEYS: &[&str] = &["space", "enter", "tab", "escape", "backspace"];

/// Whether a key-down is text the pane leaves to the OS text-input system (it then sends the committed text with
/// [`Keyboard::text`]): printable, not a named key, and no Ctrl, Alt or Cmd, except AltGr (Ctrl+Alt) text.
pub fn is_text_key(key: &str, key_char: Option<&str>, m: Mods) -> bool {
    let altgr = m.control && m.alt && !m.platform;
    printable(key_char).is_some()
        && (altgr || !(m.control || m.alt || m.platform))
        && !NAMED_TEXT_KEYS.contains(&key)
}

/// Key-down / key-up pairing for the named keys: finds a press the platform dropped before the pane saw it.
/// Bounded: only names with a keysym of their own are tracked.
#[derive(Debug, Default)]
struct Pairing {
    /// (key, a key-down arrived since its last key-up, a full press was seen during this capture)
    keys: Vec<(String, bool, bool)>,
}

impl Pairing {
    fn tracked(key: &str) -> bool {
        key.chars().count() > 1 && keysym(key).is_some()
    }

    fn entry(&mut self, key: &str) -> Option<&mut (String, bool, bool)> {
        if !Self::tracked(key) {
            return None;
        }
        let i = match self.keys.iter().position(|e| e.0 == key) {
            Some(i) => i,
            None => {
                self.keys.push((key.to_string(), false, false));
                self.keys.len() - 1
            }
        };
        self.keys.get_mut(i)
    }

    fn down(&mut self, key: &str) {
        if let Some(e) = self.entry(key) {
            e.1 = true;
        }
    }

    /// True when this key-up had no key-down since the previous key-up of a key already seen pressed.
    fn up(&mut self, key: &str) -> bool {
        let Some(e) = self.entry(key) else {
            return false;
        };
        if std::mem::take(&mut e.1) {
            e.2 = true;
            false
        } else {
            e.2
        }
    }
}

/// Keyboard state for one pane: what the server believes is held.
#[derive(Debug, Default)]
pub struct Keyboard {
    remote: Mods,
    pairing: Pairing,
    /// The text of the last key-down sent as a key (Space, Ctrl+Alt+...): the OS may commit it as text as well, and
    /// it must not be typed twice.
    sent_as_key: Option<String>,
    /// The Cmd key held now was used on this computer (Cmd+H, Cmd+Tab): the remote hears no more of it until it is
    /// pressed again ([`Self::kept_here`]).
    here: bool,
}

fn key(keysym: u32, down: bool) -> Command {
    Command::Key { keysym, down }
}

fn tap(out: &mut Vec<Command>, sym: u32) {
    out.push(key(sym, true));
    out.push(key(sym, false));
}

impl Keyboard {
    pub fn new() -> Keyboard {
        Keyboard::default()
    }

    fn set(out: &mut Vec<Command>, held: &mut bool, want: bool, sym: u32) {
        if *held != want {
            *held = want;
            out.push(key(sym, want));
        }
    }

    fn sync(&mut self, m: Mods, out: &mut Vec<Command>) {
        Self::set(out, &mut self.remote.control, m.control, keysym::CONTROL_L);
        Self::set(out, &mut self.remote.alt, m.alt, keysym::ALT_L);
        Self::set(out, &mut self.remote.shift, m.shift, keysym::SHIFT_L);
        Self::set(out, &mut self.remote.platform, m.platform, keysym::SUPER_L);
    }

    /// The local modifiers changed (GPUI `ModifiersChangedEvent`).
    pub fn modifiers_changed(&mut self, mut m: Mods) -> Vec<Command> {
        if m.platform {
            m.platform = !self.here;
        } else {
            self.here = false;
        }
        let mut out = Vec::new();
        self.sync(m, &mut out);
        out
    }

    /// Ctrl down and up while the server holds Super: letting go of it then opens no Start menu or overview.
    fn mask_win(&mut self, out: &mut Vec<Command>) {
        if self.remote.platform && !self.remote.control {
            for down in [true, false] {
                Self::set(out, &mut self.remote.control, down, keysym::CONTROL_L);
            }
        }
    }

    /// A shortcut of this computer was pressed, or the keyboard came here with Cmd already held: the remote must not take
    /// Cmd's release for a lone press, which opens the Start menu (APP-125). A chord that follows still brings it back.
    pub fn kept_here(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
        self.here = true;
        self.mask_win(&mut out);
        Self::set(&mut out, &mut self.remote.platform, false, keysym::SUPER_L);
        out
    }

    /// An input-method composition started, changed or committed: the keys it consumed never reached the pane.
    pub fn composition_changed(&mut self) {
        self.pairing = Pairing::default();
    }

    /// A capture began: forget key pairing from before it.
    pub fn begin_capture(&mut self) {
        self.pairing = Pairing::default();
        self.sent_as_key = None;
    }

    /// Every key-down the pane sees while captured, before it decides what to do with it.
    pub fn note_down(&mut self, key: &str) {
        self.pairing.down(key);
        self.sent_as_key = None;
    }

    /// One key-down. `key` is GPUI's key name, `key_char` the typed text.
    pub fn key_down(&mut self, key: &str, key_char: Option<&str>, m: Mods) -> Vec<Command> {
        let out = self.key_down_inner(key, key_char, m);
        if !out.is_empty() {
            self.sent_as_key = printable(key_char).map(str::to_string);
        }
        out
    }

    fn key_down_inner(&mut self, key: &str, key_char: Option<&str>, m: Mods) -> Vec<Command> {
        let mut out = Vec::new();
        let altgr = m.control && m.alt && !m.platform;
        let chord = (m.control || m.alt || m.platform) && !altgr;
        if !chord
            && !NAMED_TEXT_KEYS.contains(&key)
            && let Some(text) = printable(key_char)
        {
            // Text that reached the key path (no text-input system): characters, never a chord.
            self.text_into(text, m.shift, &mut out);
            return out;
        }
        let sym = if chord && key.chars().count() == 1 {
            // Ctrl+C and Ctrl+c are the same chord: X clients look for the lower-case letter.
            key.chars()
                .next()
                .and_then(|c| char_keysym(c.to_ascii_lowercase()))
        } else {
            keysym(key)
        };
        if let Some(sym) = sym {
            self.sync(m, &mut out);
            tap(&mut out, sym);
        }
        out
    }

    fn text_into(&mut self, text: &str, shift: bool, out: &mut Vec<Command>) {
        self.sync(
            Mods {
                shift,
                ..Mods::default()
            },
            out,
        );
        for sym in text.chars().filter_map(char_keysym) {
            tap(out, sym);
        }
    }

    /// Text committed by the OS text-input system (typing, IME, dead keys, dictation, synthetic typing): each
    /// character as its keysym, with Ctrl, Alt and Cmd released. Nothing is cut.
    pub fn text(&mut self, text: &str) -> Vec<Command> {
        if self.sent_as_key.take().as_deref() == Some(text) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let shift = self.remote.shift;
        self.text_into(text, shift, &mut out);
        out
    }

    /// One character typed by MyXterm itself ("Type the clipboard"): like [`Self::text`], and Enter and Tab as keys.
    pub fn typed(&mut self, ch: char) -> Vec<Command> {
        self.sent_as_key = None;
        let sym = match ch {
            '\n' => keysym::RETURN,
            '\t' => keysym::TAB,
            _ => return self.text(ch.encode_utf8(&mut [0; 4])),
        };
        let mut out = Vec::new();
        self.sync(Mods::default(), &mut out);
        tap(&mut out, sym);
        out
    }

    /// One key-up. Sends the press when the platform dropped this key's key-down; chords are never replayed.
    pub fn key_up(&mut self, key: &str, m: Mods) -> Vec<Command> {
        if !self.pairing.up(key) || m.control || m.alt || m.platform {
            return Vec::new();
        }
        self.key_down_inner(key, None, m)
    }

    /// Focus left the pane (or capture was released): nothing may stay held on the server.
    pub fn release_all(&mut self) -> Vec<Command> {
        self.begin_capture();
        let mut out = Vec::new();
        self.mask_win(&mut out);
        self.sync(Mods::default(), &mut out);
        out.push(Command::ReleaseAll);
        out
    }

    /// Ctrl+Alt+Del from the pane's "Send keys" menu (it reboots a Linux console: the menu confirms for PROD).
    pub fn ctrl_alt_del(&mut self) -> Vec<Command> {
        let mut out = self.release_all();
        for (sym, down) in [
            (keysym::CONTROL_L, true),
            (keysym::ALT_L, true),
            (keysym::DELETE, true),
            (keysym::DELETE, false),
            (keysym::ALT_L, false),
            (keysym::CONTROL_L, false),
        ] {
            out.push(key(sym, down));
        }
        out
    }
}

/// Mouse buttons in the RFB mask.
pub mod button {
    pub const LEFT: u8 = 1 << 0;
    pub const MIDDLE: u8 = 1 << 1;
    pub const RIGHT: u8 = 1 << 2;
    pub const WHEEL_UP: u8 = 1 << 3;
    pub const WHEEL_DOWN: u8 = 1 << 4;
    pub const WHEEL_LEFT: u8 = 1 << 5;
    pub const WHEEL_RIGHT: u8 = 1 << 6;
}

/// Pixels of precise (trackpad) scrolling per notch.
const PX_PER_NOTCH: f32 = 40.0;
/// Notches sent for one scroll event at most (a flick does not queue hundreds).
const MAX_NOTCHES: u32 = 10;

/// Pointer state for one pane.
#[derive(Debug, Default)]
pub struct Mouse {
    buttons: u8,
    x: u16,
    y: u16,
    acc_x: f32,
    acc_y: f32,
}

impl Mouse {
    pub fn new() -> Mouse {
        Mouse::default()
    }

    fn at(&self, buttons: u8) -> Command {
        Command::Pointer {
            buttons,
            x: self.x,
            y: self.y,
        }
    }

    /// The pointer moved to remote pixel (`x`, `y`).
    pub fn moved(&mut self, x: u16, y: u16) -> Command {
        self.x = x;
        self.y = y;
        self.at(self.buttons)
    }

    /// A button (one of [`button`]'s LEFT, MIDDLE, RIGHT) went down or up at (`x`, `y`).
    pub fn button(&mut self, b: u8, down: bool, x: u16, y: u16) -> Command {
        self.x = x;
        self.y = y;
        if down {
            self.buttons |= b;
        } else {
            self.buttons &= !b;
        }
        self.at(self.buttons)
    }

    /// Scroll deltas at the pointer: one press + release of the wheel button per notch. `lines`: a notched wheel
    /// (delta in lines) or a trackpad (pixels). Positive y = content moves down (wheel towards the user, "up"), as
    /// GPUI reports it.
    pub fn scroll(&mut self, dx: f32, dy: f32, lines: bool) -> Vec<Command> {
        let per = if lines { 1.0 } else { 1.0 / PX_PER_NOTCH };
        self.acc_x += dx * per;
        self.acc_y += dy * per;
        let mut out = Vec::new();
        for (acc, pos, neg) in [
            (&mut self.acc_y, button::WHEEL_UP, button::WHEEL_DOWN),
            (&mut self.acc_x, button::WHEEL_LEFT, button::WHEEL_RIGHT),
        ] {
            let mut n = 0;
            while acc.abs() >= 1.0 && n < MAX_NOTCHES {
                let b = if *acc > 0.0 { pos } else { neg };
                *acc -= acc.signum();
                out.push(Command::Pointer {
                    buttons: self.buttons | b,
                    x: self.x,
                    y: self.y,
                });
                out.push(Command::Pointer {
                    buttons: self.buttons,
                    x: self.x,
                    y: self.y,
                });
                n += 1;
            }
            if n == MAX_NOTCHES {
                *acc = 0.0;
            }
        }
        out
    }

    /// A button is down.
    pub fn held(&self) -> bool {
        self.buttons != 0
    }

    /// Focus left the pane: the buttons are up (the helper's `ReleaseAll` releases them on the server).
    pub fn release_all(&mut self) {
        self.buttons = 0;
        self.acc_x = 0.0;
        self.acc_y = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(cmds: &[Command]) -> Vec<(u32, bool)> {
        cmds.iter()
            .filter_map(|c| match c {
                Command::Key { keysym, down } => Some((*keysym, *down)),
                _ => None,
            })
            .collect()
    }

    const SHIFT: Mods = Mods {
        shift: true,
        control: false,
        alt: false,
        platform: false,
    };
    const CTRL: Mods = Mods {
        control: true,
        shift: false,
        alt: false,
        platform: false,
    };

    /// BUG-255: Xvnc made "Привет" into "ПРИВЕТ" from Unicode keysyms.
    #[test]
    fn letters_with_an_older_keysym_go_as_that() {
        assert!(OLD.windows(2).all(|w| w[0].0 < w[1].0), "sorted");
        let sent: Vec<_> = "Прґ№čΩא€".chars().filter_map(char_keysym).collect();
        assert_eq!(
            sent,
            [0x6f0, 0x6d2, 0x6ad, 0x6b0, 0x1e8, 0x7d9, 0xce0, 0x20ac]
        );
        assert_eq!(char_keysym('中'), Some(0x0100_4e2d));
    }

    #[test]
    fn keysym_table() {
        assert_eq!(keysym("a"), Some(0x61));
        assert_eq!(keysym("A"), Some(0x41));
        assert_eq!(keysym("enter"), Some(keysym::RETURN));
        assert_eq!(keysym("f1"), Some(0xffbe));
        assert_eq!(keysym("f12"), Some(0xffc9));
        assert_eq!(keysym("f24"), Some(0xffd5));
        assert_eq!(keysym("f25"), None);
        assert_eq!(keysym("delete"), Some(0xffff));
        assert_eq!(keysym("é"), Some(0xe9), "Latin-1 as itself");
        assert_eq!(keysym("ж"), Some(0x06d6), "a keysym of its own");
        assert_eq!(char_keysym('€'), Some(0x20ac));
        assert_eq!(char_keysym('\n'), None);
        assert_eq!(keysym("nonsense"), None);
    }

    #[test]
    fn text_goes_as_keysyms_on_any_layout_with_shift_as_held() {
        let mut k = Keyboard::new();
        assert_eq!(
            keys(&k.text("aж")),
            vec![(0x61, true), (0x61, false), (0x06d6, true), (0x06d6, false)]
        );
        assert_eq!(
            keys(&k.modifiers_changed(SHIFT)),
            vec![(keysym::SHIFT_L, true)]
        );
        assert_eq!(
            keys(&k.text("A")),
            vec![(0x41, true), (0x41, false)],
            "Shift stays held"
        );
        // Control characters are never typed.
        assert!(keys(&k.text("\u{1b}\r")).is_empty());
    }

    #[test]
    fn altgr_text_releases_ctrl_and_alt_first() {
        let mut k = Keyboard::new();
        let altgr = Mods {
            control: true,
            alt: true,
            ..Mods::default()
        };
        k.modifiers_changed(altgr);
        assert!(is_text_key("q", Some("@"), altgr));
        let out = k.text("@");
        assert_eq!(
            keys(&out),
            vec![
                (keysym::CONTROL_L, false),
                (keysym::ALT_L, false),
                (0x40, true),
                (0x40, false)
            ]
        );
    }

    #[test]
    fn chords_go_as_lowercase_keysyms_with_modifiers_held() {
        let mut k = Keyboard::new();
        assert!(!is_text_key("c", Some("c"), CTRL));
        let out = k.key_down("c", Some("c"), CTRL);
        assert_eq!(
            keys(&out),
            vec![(keysym::CONTROL_L, true), (0x63, true), (0x63, false)]
        );
        let ctrl_shift = Mods {
            shift: true,
            ..CTRL
        };
        let out = k.key_down("C", Some("C"), ctrl_shift);
        assert_eq!(
            keys(&out),
            vec![(keysym::SHIFT_L, true), (0x63, true), (0x63, false)]
        );
        let cmd = Mods {
            platform: true,
            ..Mods::default()
        };
        let out = k.key_down("r", Some("r"), cmd);
        assert_eq!(
            keys(&out),
            vec![
                (keysym::CONTROL_L, false),
                (keysym::SHIFT_L, false),
                (keysym::SUPER_L, true),
                (0x72, true),
                (0x72, false)
            ]
        );
    }

    #[test]
    fn named_keys_tap_and_are_not_typed_twice() {
        let mut k = Keyboard::new();
        k.note_down("enter");
        assert_eq!(
            keys(&k.key_down("enter", Some("\r"), Mods::default())),
            vec![(keysym::RETURN, true), (keysym::RETURN, false)]
        );
        k.note_down("space");
        assert_eq!(
            keys(&k.key_down("space", Some(" "), Mods::default())),
            vec![(0x20, true), (0x20, false)]
        );
        assert!(
            k.text(" ").is_empty(),
            "the OS commit of the same space is not typed again"
        );
        assert_eq!(
            keys(&k.key_down("left", None, SHIFT)),
            vec![
                (keysym::SHIFT_L, true),
                (keysym::LEFT, true),
                (keysym::LEFT, false)
            ]
        );
    }

    #[test]
    fn a_dropped_key_down_is_sent_at_its_key_up_but_never_a_chord() {
        let mut k = Keyboard::new();
        k.begin_capture();
        k.note_down("backspace");
        k.key_down("backspace", None, Mods::default());
        assert!(k.key_up("backspace", Mods::default()).is_empty());
        // The platform swallowed the next key-down: its key-up sends the press.
        assert_eq!(
            keys(&k.key_up("backspace", Mods::default())),
            vec![(keysym::BACKSPACE, true), (keysym::BACKSPACE, false)]
        );
        assert!(k.key_up("backspace", CTRL).is_empty());
        // A key never seen pressed in this capture never leaks.
        assert!(k.key_up("delete", Mods::default()).is_empty());
    }

    /// BUG-316: Cmd+H and Cmd+M belong to this Mac. The Cmd let go after them opened the Start menu over there.
    #[test]
    fn a_shortcut_of_this_computer_is_no_lone_windows_key() {
        let mut k = Keyboard::new();
        let cmd = Mods {
            platform: true,
            ..Mods::default()
        };
        let quiet = [
            (keysym::CONTROL_L, true),
            (keysym::CONTROL_L, false),
            (keysym::SUPER_L, false),
        ];
        assert_eq!(keys(&k.modifiers_changed(cmd)), [(keysym::SUPER_L, true)]);
        assert_eq!(keys(&k.kept_here()), quiet);
        // Still held: nothing of it goes there, nor its release.
        assert!(keys(&k.modifiers_changed(cmd)).is_empty());
        assert!(keys(&k.modifiers_changed(Mods::default())).is_empty());
        // The next lone press is the remote's again.
        assert_eq!(keys(&k.modifiers_changed(cmd)), [(keysym::SUPER_L, true)]);
        assert_eq!(
            keys(&k.modifiers_changed(Mods::default())),
            [(keysym::SUPER_L, false)]
        );
        // The keyboard came here with Cmd held (Cmd+Tab): a chord still works, a release alone says nothing.
        assert!(keys(&k.kept_here()).is_empty());
        assert!(keys(&k.modifiers_changed(cmd)).is_empty());
        let out = keys(&k.key_down("r", Some("r"), cmd));
        assert_eq!(out.first(), Some(&(keysym::SUPER_L, true)));
        assert!(out.len() >= 3, "{out:?}");
        k.modifiers_changed(Mods::default());
        assert!(keys(&k.release_all()).is_empty(), "nothing is left held");
    }

    #[test]
    fn release_all_and_ctrl_alt_del() {
        let mut k = Keyboard::new();
        k.modifiers_changed(Mods {
            control: true,
            platform: true,
            ..Mods::default()
        });
        let out = k.release_all();
        assert_eq!(
            keys(&out),
            vec![(keysym::CONTROL_L, false), (keysym::SUPER_L, false)]
        );
        assert_eq!(out.last(), Some(&Command::ReleaseAll));
        let out = k.ctrl_alt_del();
        assert_eq!(out[0], Command::ReleaseAll);
        assert_eq!(
            keys(&out),
            vec![
                (keysym::CONTROL_L, true),
                (keysym::ALT_L, true),
                (keysym::DELETE, true),
                (keysym::DELETE, false),
                (keysym::ALT_L, false),
                (keysym::CONTROL_L, false)
            ]
        );
    }

    fn pointers(cmds: &[Command]) -> Vec<u8> {
        cmds.iter()
            .filter_map(|c| match c {
                Command::Pointer { buttons, .. } => Some(*buttons),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn buttons_and_wheel() {
        let mut m = Mouse::new();
        assert_eq!(
            m.button(button::LEFT, true, 10, 20),
            Command::Pointer {
                buttons: 1,
                x: 10,
                y: 20
            }
        );
        assert_eq!(
            m.moved(11, 21),
            Command::Pointer {
                buttons: 1,
                x: 11,
                y: 21
            }
        );
        assert_eq!(
            m.button(button::RIGHT, true, 11, 21),
            Command::Pointer {
                buttons: 5,
                x: 11,
                y: 21
            }
        );
        assert_eq!(
            m.button(button::LEFT, false, 11, 21),
            Command::Pointer {
                buttons: 4,
                x: 11,
                y: 21
            }
        );
        m.button(button::RIGHT, false, 11, 21);
        // Two notches up, one press/release pair each, at the pointer.
        assert_eq!(pointers(&m.scroll(0.0, 2.0, true)), vec![8, 0, 8, 0]);
        assert_eq!(pointers(&m.scroll(0.0, -1.0, true)), vec![16, 0]);
        assert_eq!(pointers(&m.scroll(1.0, 0.0, true)), vec![32, 0]);
        // Trackpad pixels accumulate to notches.
        assert!(m.scroll(0.0, 30.0, false).is_empty());
        assert_eq!(pointers(&m.scroll(0.0, 10.0, false)), vec![8, 0]);
        // A flick is capped.
        assert_eq!(m.scroll(0.0, 500.0, true).len(), 2 * MAX_NOTCHES as usize);
        assert!(
            m.scroll(0.0, 0.0, true).is_empty(),
            "the rest of the flick is dropped"
        );
        // A held button stays held across the wheel.
        m.button(button::LEFT, true, 1, 1);
        assert_eq!(pointers(&m.scroll(0.0, 1.0, true)), vec![9, 1]);
    }
}
