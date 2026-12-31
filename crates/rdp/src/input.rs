//! Local keyboard and mouse → RDP input (pure, unit-tested; the pane calls it).
//!
//! Keyboard. GPUI gives a key *name* and the typed text, not a physical key code (RDP_EMBED_R1 B3, P-12: the
//! physical-code GPUI patch is not done). So:
//! - Text without Ctrl/Alt/Cmd (and AltGr text: Ctrl+Alt with a printable character) is left by the pane to the
//!   OS text-input system ([`is_text_key`]), which knows the real characters; GPUI's keystroke may not (on macOS it
//!   derives a key-down's text from the *key code*, so an event with no real physical key, key code 0 from synthetic
//!   typing or auto-type, reads as "a"; IME commits, dictation and the character viewer have no key event at all).
//!   What the OS commits ([`Keyboard::text`]) goes character by character as:
//!   - **scancodes** for every character the US layout has (Shift added when the US layout needs it), whether or
//!     not a physical key produced it: ordinary typing, and also synthetic typing (key code 0), dictation, text
//!     replacements and auto-type. Windows consoles (conhost: cmd, PowerShell) and many games ignore RDP Unicode
//!     events, so text that has a key must arrive as that key (seen live 2026-11-30: synthetic typing into
//!     PowerShell arrived as only its real "a"s). The remote is assumed to use the US layout (the client announces
//!     it); GPUI gives no physical key codes (P-12), so the position comes from the character;
//!   - **Unicode** events for characters the US layout doesn't have (Cyrillic, é, CJK IME commits, emoji).
//!
//!   Nothing is cut: a long commit is sent whole (the pane's outbox applies backpressure).
//! - Everything else (Enter, Tab, arrows, F-keys, and every chord with Ctrl, Alt or Cmd) goes as **set-1
//!   scancodes** for the key's US position. On a non-US layout a chord like Ctrl+Z uses the key named "z", which
//!   may sit elsewhere on the physical keyboard: documented limitation until the GPUI patch lands.
//! - Non-modifier keys are sent as press + release at key-down (local auto-repeat sends more key-downs), so a
//!   missed key-up can never leave a key stuck. Modifiers follow the local state and are released on focus loss.
//!   A modifier a key or character needs that the user doesn't hold (synthesized input carries no modifier key
//!   events) is released right after it, and every mouse event first brings the remote to the event's own
//!   modifiers, so nothing the user doesn't hold reaches a remote click or wheel turn (BUG-118).
//! - A key-down the platform swallowed before the pane saw it (macOS: a non-text key goes to the input context
//!   first, and GPUI drops it when the context claims it without calling back) still has its key-up: a named key
//!   whose key-up arrives with no key-down since its last key-up is sent then ([`Keyboard::key_up`]), once the
//!   pane has seen that key pressed during this capture (so a key pressed before capture never leaks through).
//! - Cmd (macOS) / Windows key → the remote Windows key.
//!
//! A session whose keyboard layout is the remote computer's (issue #544, [`Keyboard::by_key`]) sends the keys themselves:
//! [`Keyboard::physical`] takes the scancode of the pressed key, whatever it types here, and the remote's layout makes
//! the character. That is also what a remote desktop inside this one needs. Text that has no key (dictation, "Type the
//! clipboard") goes as Unicode then: which key types it there is not known.
//!
//! Mouse: absolute positions in remote pixels, mapped through the letterboxed fit of the desktop in the pane.

use crate::proto::Command;
pub use myxterm_remote_display::fit::Fit;

pub use myxterm_remote_display::input::Mods;

const LCTRL: u16 = 0x1D;
const LSHIFT: u16 = 0x2A;
const LALT: u16 = 0x38;
const RALT: u16 = 0xE038;
const LWIN: u16 = 0xE05B;
const RWIN: u16 = 0xE05C;
/// Shift, Ctrl and Alt by their own scancodes, left and right: which modifier, and its bit in [`Keyboard::raw_mods`].
const RAW_MODS: [(u16, Mod, u8); 6] = [
    (LSHIFT, Mod::Shift, 1),
    (0x36, Mod::Shift, 2),
    (LCTRL, Mod::Control, 4),
    (0xE01D, Mod::Control, 8),
    (LALT, Mod::Alt, 16),
    (0xE038, Mod::Alt, 32),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mod {
    Shift,
    Control,
    Alt,
}

fn is_modifier(code: u16) -> bool {
    matches!(code, LCTRL | LSHIFT | LALT | RALT | LWIN | RWIN)
}

/// Set-1 scancode (`0xE0xx` = extended) for a GPUI key name, and whether the name implies Shift (`"!"` is Shift+1).
pub fn scancode(key: &str) -> Option<(u16, bool)> {
    let plain = |c| Some((c, false));
    let shifted = |c| Some((c, true));
    let k = key;
    if k.chars().count() == 1 {
        let ch = k.chars().next()?;
        if ch.is_ascii_uppercase() {
            return scancode(&ch.to_ascii_lowercase().to_string()).map(|(c, _)| (c, true));
        }
        return match ch {
            '1' => plain(0x02),
            '2' => plain(0x03),
            '3' => plain(0x04),
            '4' => plain(0x05),
            '5' => plain(0x06),
            '6' => plain(0x07),
            '7' => plain(0x08),
            '8' => plain(0x09),
            '9' => plain(0x0A),
            '0' => plain(0x0B),
            '-' => plain(0x0C),
            '=' => plain(0x0D),
            'q' => plain(0x10),
            'w' => plain(0x11),
            'e' => plain(0x12),
            'r' => plain(0x13),
            't' => plain(0x14),
            'y' => plain(0x15),
            'u' => plain(0x16),
            'i' => plain(0x17),
            'o' => plain(0x18),
            'p' => plain(0x19),
            '[' => plain(0x1A),
            ']' => plain(0x1B),
            'a' => plain(0x1E),
            's' => plain(0x1F),
            'd' => plain(0x20),
            'f' => plain(0x21),
            'g' => plain(0x22),
            'h' => plain(0x23),
            'j' => plain(0x24),
            'k' => plain(0x25),
            'l' => plain(0x26),
            ';' => plain(0x27),
            '\'' => plain(0x28),
            '`' => plain(0x29),
            '\\' => plain(0x2B),
            'z' => plain(0x2C),
            'x' => plain(0x2D),
            'c' => plain(0x2E),
            'v' => plain(0x2F),
            'b' => plain(0x30),
            'n' => plain(0x31),
            'm' => plain(0x32),
            ',' => plain(0x33),
            '.' => plain(0x34),
            '/' => plain(0x35),
            ' ' => plain(0x39),
            '!' => shifted(0x02),
            '@' => shifted(0x03),
            '#' => shifted(0x04),
            '$' => shifted(0x05),
            '%' => shifted(0x06),
            '^' => shifted(0x07),
            '&' => shifted(0x08),
            '*' => shifted(0x09),
            '(' => shifted(0x0A),
            ')' => shifted(0x0B),
            '_' => shifted(0x0C),
            '+' => shifted(0x0D),
            '{' => shifted(0x1A),
            '}' => shifted(0x1B),
            ':' => shifted(0x27),
            '"' => shifted(0x28),
            '~' => shifted(0x29),
            '|' => shifted(0x2B),
            '<' => shifted(0x33),
            '>' => shifted(0x34),
            '?' => shifted(0x35),
            _ => None,
        };
    }
    match k {
        "escape" => plain(0x01),
        "backspace" => plain(0x0E),
        "tab" => plain(0x0F),
        "enter" => plain(0x1C),
        "space" => plain(0x39),
        "capslock" => plain(0x3A),
        "f1" => plain(0x3B),
        "f2" => plain(0x3C),
        "f3" => plain(0x3D),
        "f4" => plain(0x3E),
        "f5" => plain(0x3F),
        "f6" => plain(0x40),
        "f7" => plain(0x41),
        "f8" => plain(0x42),
        "f9" => plain(0x43),
        "f10" => plain(0x44),
        "f11" => plain(0x57),
        "f12" => plain(0x58),
        "f13" => plain(0x64),
        "f14" => plain(0x65),
        "f15" => plain(0x66),
        "f16" => plain(0x67),
        "f17" => plain(0x68),
        "f18" => plain(0x69),
        "f19" => plain(0x6A),
        "f20" => plain(0x6B),
        "f21" => plain(0x6C),
        "f22" => plain(0x6D),
        "f23" => plain(0x6E),
        "f24" => plain(0x76),
        "home" => plain(0xE047),
        "up" => plain(0xE048),
        "pageup" => plain(0xE049),
        "left" => plain(0xE04B),
        "right" => plain(0xE04D),
        "end" => plain(0xE04F),
        "down" => plain(0xE050),
        "pagedown" => plain(0xE051),
        "insert" => plain(0xE052),
        "delete" => plain(0xE053),
        "menu" => plain(0xE05D),
        _ => None,
    }
}

/// The text a key-down should send as Unicode, if it is text: one or more printable characters.
fn printable(key_char: Option<&str>) -> Option<&str> {
    let t = key_char?;
    (!t.is_empty() && t.chars().all(|c| !c.is_control())).then_some(t)
}

/// Whether a key-down is text the pane leaves to the OS text-input system (it then sends the committed text with
/// [`Keyboard::text`]): printable, not a named key, and no Ctrl, Alt or Cmd, except AltGr (Ctrl+Alt) text.
pub fn is_text_key(key: &str, key_char: Option<&str>, m: Mods) -> bool {
    let altgr = m.control && m.alt && !m.platform;
    printable(key_char).is_some()
        && (altgr || !(m.control || m.alt || m.platform))
        && !NAMED_TEXT_KEYS.contains(&key)
}

/// Keys that produce text but go as keys, so chords and repeat behave like keys.
const NAMED_TEXT_KEYS: &[&str] = &["space", "enter", "tab", "escape", "backspace"];

/// Key-down / key-up pairing for the named keys (Backspace, arrows, Enter, F-keys...): finds a press the platform
/// dropped before the pane saw it. Bounded: only names in the scancode table are tracked.
#[derive(Debug, Default)]
struct Pairing {
    /// (key, a key-down arrived since its last key-up, a full press was seen during this capture)
    keys: Vec<(String, bool, bool)>,
}

impl Pairing {
    fn tracked(key: &str) -> bool {
        key.chars().count() > 1 && scancode(key).is_some()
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

/// Keyboard state for one pane: what the remote believes is held.
#[derive(Debug, Default)]
pub struct Keyboard {
    remote: Mods,
    /// The modifiers the user physically holds, as far as the pane knows: from modifier changes and pointer events,
    /// never from a key's own modifiers (synthesized input carries those without any modifier key event). After
    /// every key or character the remote is brought back to this (BUG-118).
    local: Mods,
    pairing: Pairing,
    /// The text of the last key-down sent as a key (Space, Win+R): the OS may commit it as text as well
    /// (Windows posts WM_CHAR for every key-down), and it must not be typed twice.
    sent_as_key: Option<String>,
    /// A Windows key taken by the hook is held ([`Self::raw`]).
    raw_win: bool,
    /// Shift, Ctrl and Alt keys pressed while it was held ([`RAW_MODS`]): the platform doesn't know of them, also after
    /// the Windows key is up again.
    raw_mods: u8,
    /// The Cmd key held now was used on this computer (Cmd+H, Cmd+Tab): the remote hears no more of it until it is
    /// pressed again ([`Self::kept_here`]).
    here: bool,
    /// The remote computer's layout makes the characters ([`Self::by_key`]).
    by_key: bool,
    /// The Alt held now is AltGr ([`Self::set_altgr`]), and whether the remote holds it.
    altgr: bool,
    /// Its Ctrl is the platform's own doing.
    altgr_ctrl: bool,
    remote_altgr: bool,
    /// Caps Lock and Num Lock as the remote was last told ([`Self::locks`]).
    locks: Option<(bool, bool)>,
}

impl Keyboard {
    pub fn new() -> Keyboard {
        Keyboard::default()
    }

    /// Whether the remote computer's layout makes the characters. Set before the desktop gets the keyboard.
    pub fn by_key(&mut self, on: bool) {
        self.by_key = on;
    }

    /// Whether the Alt that is held is AltGr, before the modifiers that name it: it is a key of its own for the remote's
    /// layout. `with_ctrl`: the platform reports it as Ctrl and Alt.
    pub fn set_altgr(&mut self, on: bool, with_ctrl: bool) {
        self.altgr = on;
        self.altgr_ctrl = with_ctrl;
    }

    /// The remote's Caps Lock and Num Lock follow this computer's, for keys that mean something else with them. Nothing
    /// when the remote knows. The server takes this for "every key is up" (MS-RDPBCGR 2.2.8.1.1.3.1.1.5), so what is held
    /// is pressed again.
    pub fn locks(&mut self, caps: bool, num: bool) -> Vec<Command> {
        if self.locks == Some((caps, num)) {
            return Vec::new();
        }
        self.locks = Some((caps, num));
        let mut out = vec![Command::SyncLocks {
            caps,
            num,
            scroll: false,
        }];
        self.remote = Mods::default();
        self.remote_altgr = false;
        self.sync(self.local, &mut out);
        out
    }

    /// One key-down by the key itself ([`Self::by_key`]). `m` as the platform reports it: Shift may be missing, a
    /// character it made ("!") has it in its name already.
    pub fn physical(&mut self, scancode: u16, key_char: Option<&str>, m: Mods) -> Vec<Command> {
        let mut out = Vec::new();
        self.lost_win(&mut out);
        let mut m = self.with_raw(m);
        m.shift |= self.local.shift;
        self.sync(m, &mut out);
        out.extend([true, false].map(|down| Command::Key { scancode, down }));
        self.restore(&mut out);
        self.sent_as_key = printable(key_char).map(str::to_string);
        out
    }

    fn set(out: &mut Vec<Command>, held: &mut bool, want: bool, code: u16) {
        if *held != want {
            *held = want;
            out.push(Command::Key {
                scancode: code,
                down: want,
            });
        }
    }

    fn sync(&mut self, mut m: Mods, out: &mut Vec<Command>) {
        let altgr = m.alt && self.altgr;
        m.alt &= !altgr;
        m.control &= !(altgr && self.altgr_ctrl);
        Self::set(out, &mut self.remote_altgr, altgr, RALT);
        Self::set(out, &mut self.remote.control, m.control, LCTRL);
        Self::set(out, &mut self.remote.alt, m.alt, LALT);
        Self::set(out, &mut self.remote.shift, m.shift, LSHIFT);
        Self::set(out, &mut self.remote.platform, m.platform, LWIN);
    }

    /// After a key or character: releases every modifier it pressed that the user doesn't hold. One the user holds
    /// but the character needed up (AltGr text, Shift before a Unicode character) is not pressed again here (a
    /// lone Alt press and release opens the remote's menu bar); the next chord, modifier change or mouse event
    /// brings it back.
    fn restore(&mut self, out: &mut Vec<Command>) {
        let (r, l) = (self.remote, self.local);
        let keep = Mods {
            control: r.control && l.control,
            alt: (r.alt || self.remote_altgr) && l.alt,
            shift: r.shift && l.shift,
            platform: r.platform && l.platform,
        };
        self.sync(keep, out);
    }

    /// The local modifiers changed (GPUI `ModifiersChangedEvent`).
    pub fn modifiers_changed(&mut self, m: Mods) -> Vec<Command> {
        let mut m = self.with_raw(m);
        if m.platform {
            m.platform = !self.here;
        } else {
            self.here = false;
        }
        self.local = m;
        let mut out = Vec::new();
        self.sync(m, &mut out);
        out
    }

    /// A shortcut of this computer was pressed, or the keyboard came here with Cmd already held: the remote must not take
    /// Cmd's release for a lone press, which opens the Start menu (APP-125). A chord that follows still brings it back.
    pub fn kept_here(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
        self.here = true;
        self.mask_win(&mut out);
        self.local.platform = false;
        Self::set(&mut out, &mut self.remote.platform, false, LWIN);
        out
    }

    /// A key by its scancode, press and release apart, as the Windows-key hook reports them (issue #462): the Windows key
    /// itself and what is pressed while it is held. The remote then does what its own keyboard would: Start on a lone
    /// press, Run on Win+R. While the Windows key is held, modifier changes and mouse events leave it held.
    ///
    /// `quiet`: the release of a Windows key that was used on this computer; the remote must not take it for a lone
    /// press. A press without its Windows key (that one came too late and was dropped) is not typed.
    pub fn raw(&mut self, scancode: u16, down: bool, quiet: bool) -> Vec<Command> {
        let mut out = Vec::new();
        if matches!(scancode, LWIN | RWIN) {
            if quiet && !down {
                self.mask_win(&mut out);
            }
            self.raw_win = down;
            self.local.platform = down;
            // One Windows key on the remote, whichever side: its state is tracked with the other modifiers.
            Self::set(&mut out, &mut self.remote.platform, down, LWIN);
            return out;
        }
        if down && !self.raw_win {
            return out;
        }
        if let Some((_, which, bit)) = RAW_MODS.iter().find(|m| m.0 == scancode) {
            if down {
                self.raw_mods |= bit;
            } else {
                self.raw_mods &= !bit;
            }
            let held = self.raw_mod(*which);
            let (l, r) = (&mut self.local, &mut self.remote);
            let (local, remote, code) = match which {
                Mod::Shift => (&mut l.shift, &mut r.shift, LSHIFT),
                Mod::Control => (&mut l.control, &mut r.control, LCTRL),
                Mod::Alt => (&mut l.alt, &mut r.alt, LALT),
            };
            *local = held;
            Self::set(&mut out, remote, held, code);
            return out;
        }
        out.push(Command::Key { scancode, down });
        out
    }

    /// Tab or Esc of a shortcut this computer's system keeps for itself (Alt+Tab, Ctrl+Esc), as the hook reports it: the
    /// remote gets press and release at once, with the modifiers `m` that were held here. They stay down there until the
    /// platform reports their release: the remote's window switcher needs Alt held between two presses of Tab.
    pub fn system(&mut self, scancode: u16, m: Mods) -> Vec<Command> {
        let mut out = Vec::new();
        self.lost_win(&mut out);
        self.local = m;
        self.sync(m, &mut out);
        for down in [true, false] {
            out.push(Command::Key { scancode, down });
        }
        out
    }

    /// Whether the hook's Windows key is down there.
    pub fn holds_raw(&self) -> bool {
        self.raw_win
    }

    fn raw_mod(&self, which: Mod) -> bool {
        RAW_MODS
            .iter()
            .any(|(_, m, bit)| *m == which && self.raw_mods & bit != 0)
    }

    /// The modifiers held when the platform reports `m`: it knows nothing of the keys the hook took.
    pub fn with_raw(&self, mut m: Mods) -> Mods {
        m.platform |= self.raw_win;
        m.shift |= self.raw_mod(Mod::Shift);
        m.control |= self.raw_mod(Mod::Control);
        m.alt |= self.raw_mod(Mod::Alt);
        m
    }

    /// Ctrl down and up while the remote holds the Windows key: letting go of it then opens no Start menu.
    fn mask_win(&mut self, out: &mut Vec<Command>) {
        if self.remote.platform && !self.remote.control {
            for down in [true, false] {
                Self::set(out, &mut self.remote.control, down, LCTRL);
            }
        }
    }

    /// A key or text reached the pane by the normal way. While the hook holds a Windows key none does, so its release
    /// was lost (Windows dropped the hook, the lock or consent screen came up): the remote lets go of it, and of
    /// what was pressed with it, before the key counts.
    fn lost_win(&mut self, out: &mut Vec<Command>) {
        if !self.raw_win {
            return;
        }
        self.mask_win(out);
        self.raw_win = false;
        self.raw_mods = 0;
        self.local = Mods::default();
        self.sync(Mods::default(), out);
        // An ordinary key of the shortcut may be down too.
        out.push(Command::ReleaseAll);
    }

    /// A mouse press, release, move or wheel turn is about to go to the remote with the modifiers the platform
    /// reports for it: the remote holds exactly those first, so a click or wheel turn never carries a modifier
    /// nobody holds (BUG-118) and Shift+click or Ctrl+drag still work.
    pub fn pointer(&mut self, m: Mods) -> Vec<Command> {
        self.modifiers_changed(m)
    }

    /// An input-method composition started, changed or committed: the keys it consumed never reached the pane,
    /// so their key-ups must not look like dropped presses.
    pub fn composition_changed(&mut self) {
        self.pairing = Pairing::default();
    }

    /// A capture began: forget key pairing from before it.
    pub fn begin_capture(&mut self) {
        self.pairing = Pairing::default();
        self.sent_as_key = None;
        self.locks = None;
    }

    /// Every key-down the pane sees while captured, before it decides what to do with it (pairing for
    /// [`Self::key_up`]; a new key-down also ends the "already sent as a key" window of the previous one).
    pub fn note_down(&mut self, key: &str) {
        self.pairing.down(key);
        self.sent_as_key = None;
    }

    /// One key-down. `key` is GPUI's key name, `key_char` the typed text.
    pub fn key_down(&mut self, key: &str, key_char: Option<&str>, m: Mods) -> Vec<Command> {
        let mut out = Vec::new();
        self.lost_win(&mut out);
        let m = self.with_raw(m);
        out.extend(self.key_down_inner(key, key_char, m));
        if out
            .iter()
            .any(|c| matches!(c, Command::Key { scancode, .. } if !is_modifier(*scancode)))
        {
            self.sent_as_key = printable(key_char).map(str::to_string);
        }
        out
    }

    /// Text committed by the OS text-input system (typing, IME, dead keys, dictation, the character viewer,
    /// synthetic typing): each character the US layout has as its key, the rest as Unicode events (see the module
    /// docs). The remote holds exactly the modifiers each character needs. Control characters are never sent as
    /// text; nothing is cut.
    pub fn text(&mut self, text: &str) -> Vec<Command> {
        if self.sent_as_key.take().as_deref() == Some(text) {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.lost_win(&mut out);
        let mut buf = [0u8; 4];
        for ch in text.chars().filter(|c| !c.is_control()) {
            let key = scancode(ch.encode_utf8(&mut buf)).filter(|_| !self.by_key || ch == ' ');
            match key {
                Some((code, shift)) => {
                    self.sync(
                        Mods {
                            shift,
                            ..Mods::default()
                        },
                        &mut out,
                    );
                    out.push(Command::Key {
                        scancode: code,
                        down: true,
                    });
                    out.push(Command::Key {
                        scancode: code,
                        down: false,
                    });
                }
                None => {
                    // Unicode never carries a modifier, or Windows treats it as a chord.
                    self.sync(Mods::default(), &mut out);
                    out.push(Command::Unicode { ch, down: true });
                    out.push(Command::Unicode { ch, down: false });
                }
            }
        }
        self.restore(&mut out);
        out
    }

    /// One character typed by MyXterm itself ("Type the clipboard"): like [`Self::text`], and Enter and Tab as keys.
    pub fn typed(&mut self, ch: char) -> Vec<Command> {
        self.sent_as_key = None;
        let named = match ch {
            '\n' => "enter",
            '\t' => "tab",
            _ => return self.text(ch.encode_utf8(&mut [0; 4])),
        };
        let mut out = Vec::new();
        self.sync(Mods::default(), &mut out);
        if let Some((scancode, _)) = scancode(named) {
            out.extend([true, false].map(|down| Command::Key { scancode, down }));
        }
        self.restore(&mut out);
        out
    }

    /// One key-up. Sends the press when the platform dropped this key's key-down (see the module docs); chords
    /// (Ctrl, Alt or Cmd still held) are never replayed.
    pub fn key_up(&mut self, key: &str, m: Mods) -> Vec<Command> {
        if !self.pairing.up(key) || m.control || m.alt || m.platform {
            return Vec::new();
        }
        self.key_down_inner(key, None, m)
    }

    /// One key as press + release with the modifiers it needs, then the remote back to what the user holds: a
    /// chord whose modifier no local event pressed (synthesized input) leaves nothing held.
    fn key_down_inner(&mut self, key: &str, key_char: Option<&str>, m: Mods) -> Vec<Command> {
        let mut out = self.key_alone(key, key_char, m);
        self.restore(&mut out);
        out
    }

    fn key_alone(&mut self, key: &str, key_char: Option<&str>, m: Mods) -> Vec<Command> {
        let mut out = Vec::new();
        let altgr = m.control && m.alt && !m.platform;
        let text = printable(key_char).filter(|_| altgr || !(m.control || m.alt || m.platform));
        let named = NAMED_TEXT_KEYS.contains(&key);
        if let (Some(text), false) = (text, named) {
            // Text: the remote must see no modifier, or Windows treats it as a chord.
            self.sync(Mods::default(), &mut out);
            for ch in text.chars().take(16) {
                out.push(Command::Unicode { ch, down: true });
                out.push(Command::Unicode { ch, down: false });
            }
            return out;
        }
        if let Some((code, implied_shift)) = scancode(key) {
            let mut want = m;
            want.shift |= implied_shift;
            self.sync(want, &mut out);
            out.push(Command::Key {
                scancode: code,
                down: true,
            });
            out.push(Command::Key {
                scancode: code,
                down: false,
            });
            return out;
        }
        if let Some(text) = printable(key_char) {
            self.sync(Mods::default(), &mut out);
            for ch in text.chars().take(16) {
                out.push(Command::Unicode { ch, down: true });
                out.push(Command::Unicode { ch, down: false });
            }
        }
        out
    }

    /// Focus left the pane (or capture was released): nothing may stay held on the remote.
    pub fn release_all(&mut self) -> Vec<Command> {
        self.begin_capture();
        // The pane no longer sees the keyboard: what is held now is learned again from the next event.
        self.local = Mods::default();
        self.raw_win = false;
        self.raw_mods = 0;
        let mut out = Vec::new();
        self.mask_win(&mut out);
        self.sync(Mods::default(), &mut out);
        out.push(Command::ReleaseAll);
        out
    }

    /// Ctrl+Alt+Del, sent from the strip menu (the OS never lets the chord itself through).
    pub fn ctrl_alt_del(&mut self) -> Vec<Command> {
        let mut out = self.release_all();
        for (code, down) in [
            (LCTRL, true),
            (LALT, true),
            (0xE053, true),
            (0xE053, false),
            (LALT, false),
            (LCTRL, false),
        ] {
            out.push(Command::Key {
                scancode: code,
                down,
            });
        }
        out
    }
}

/// Scroll deltas → RDP wheel units (120 per notch, at most 255 per event).
#[derive(Debug, Default)]
pub struct Wheel {
    acc_x: f32,
    acc_y: f32,
}

/// Pixels of precise (trackpad) scrolling per notch.
const PX_PER_NOTCH: f32 = 40.0;

impl Wheel {
    /// `lines`: true for a notched wheel (delta in lines), false for pixels. Positive y = content moves down
    /// (wheel towards the user), as GPUI reports it.
    pub fn scroll(&mut self, dx: f32, dy: f32, lines: bool) -> Vec<Command> {
        let per = if lines { 120.0 } else { 120.0 / PX_PER_NOTCH };
        self.acc_x += dx * per;
        self.acc_y += dy * per;
        let mut out = Vec::new();
        for (vertical, acc) in [(true, &mut self.acc_y), (false, &mut self.acc_x)] {
            while acc.abs() >= 1.0 {
                let step = acc.clamp(-255.0, 255.0).trunc();
                *acc -= step;
                // RDP: positive = away from the user (scroll up) for the vertical wheel; horizontal positive =
                // right. GPUI y is positive when content should move down, which is the same direction as "up".
                let units = if vertical {
                    step as i16
                } else {
                    -(step as i16)
                };
                out.push(Command::Wheel { vertical, units });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(cmds: &[Command]) -> Vec<(u16, bool)> {
        cmds.iter()
            .filter_map(|c| match c {
                Command::Key { scancode, down } => Some((*scancode, *down)),
                _ => None,
            })
            .collect()
    }

    fn chars(cmds: &[Command]) -> String {
        cmds.iter()
            .filter_map(|c| match c {
                Command::Unicode { ch, down: true } => Some(*ch),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn scancode_table() {
        assert_eq!(scancode("a"), Some((0x1E, false)));
        assert_eq!(scancode("A"), Some((0x1E, true)));
        assert_eq!(scancode("!"), Some((0x02, true)));
        assert_eq!(scancode("enter"), Some((0x1C, false)));
        assert_eq!(scancode("left"), Some((0xE04B, false)));
        assert_eq!(scancode("delete"), Some((0xE053, false)));
        assert_eq!(scancode("f12"), Some((0x58, false)));
        assert_eq!(scancode("ж"), None);
        assert_eq!(scancode("nonsense"), None);
    }

    #[test]
    fn plain_text_goes_as_unicode_on_any_layout() {
        let mut k = Keyboard::new();
        let out = k.key_down("a", Some("a"), Mods::default());
        assert_eq!(chars(&out), "a");
        assert!(keys(&out).is_empty());
        // Shift+a: the remote must not see Shift held while it gets 'A'.
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let out = k.modifiers_changed(shift);
        assert_eq!(keys(&out), vec![(LSHIFT, true)]);
        let out = k.key_down("a", Some("A"), shift);
        assert_eq!(keys(&out), vec![(LSHIFT, false)]);
        assert_eq!(chars(&out), "A");
        // Cyrillic and a composed dead-key character.
        assert_eq!(chars(&k.key_down("ф", Some("ф"), Mods::default())), "ф");
        assert_eq!(chars(&k.key_down("e", Some("é"), Mods::default())), "é");
    }

    /// Issue #462: what the Windows-key hook reports goes to the remote key by key; the mouse and other modifiers don't
    /// let go of the Windows key in between, and leaving the pane does.
    #[test]
    fn the_windows_key_and_its_chords_go_as_they_are_pressed() {
        let keys = |out: Vec<Command>| -> Vec<(u16, bool)> {
            out.iter()
                .filter_map(|c| match c {
                    Command::Key { scancode, down } => Some((*scancode, *down)),
                    _ => None,
                })
                .collect()
        };
        let mut k = Keyboard::new();
        assert_eq!(keys(k.raw(LWIN, true, false)), [(LWIN, true)]);
        assert_eq!(keys(k.raw(0x13, true, false)), [(0x13, true)]);
        assert_eq!(keys(k.raw(0x13, false, false)), [(0x13, false)]);
        assert!(
            keys(k.pointer(Mods::default())).is_empty(),
            "Win stays held"
        );
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        assert_eq!(keys(k.modifiers_changed(shift)), [(LSHIFT, true)]);
        assert_eq!(
            keys(k.modifiers_changed(Mods::default())),
            [(LSHIFT, false)]
        );
        assert_eq!(keys(k.raw(LWIN, false, false)), [(LWIN, false)]);
        // The right one is the same key for the remote.
        assert_eq!(keys(k.raw(RWIN, true, false)), [(LWIN, true)]);
        let out = k.release_all();
        assert!(matches!(out.last(), Some(Command::ReleaseAll)));
        let quiet = [(LCTRL, true), (LCTRL, false), (LWIN, false)];
        assert_eq!(keys(out), quiet, "no Start menu left open there");
        assert!(keys(k.pointer(Mods::default())).is_empty());
        // Win+Space and Win+L were used here.
        k.raw(LWIN, true, false);
        assert_eq!(keys(k.raw(LWIN, false, true)), quiet);
        assert!(
            keys(k.raw(0x13, true, false)).is_empty(),
            "a chord whose Windows key was dropped types nothing"
        );
    }

    /// Issue #544: with the remote computer's layout the key goes as it is, whatever it types here; the modifiers are the
    /// ones held, and nothing stays down.
    #[test]
    fn the_remote_layout_gets_the_keys_themselves() {
        let mut k = Keyboard::new();
        k.by_key(true);
        let none = Mods::default();
        let shift = Mods {
            shift: true,
            ..none
        };
        let ctrl = Mods {
            control: true,
            ..none
        };
        // "ф" and "a" are one key.
        for typed in ["ф", "a"] {
            let out = k.physical(0x1E, Some(typed), none);
            assert_eq!(keys(&out), [(0x1E, true), (0x1E, false)]);
            assert!(chars(&out).is_empty());
            assert!(k.text(typed).is_empty(), "not typed twice");
        }
        // "!" comes without Shift in its modifiers; Shift is held all the same.
        assert_eq!(keys(&k.modifiers_changed(shift)), [(LSHIFT, true)]);
        assert_eq!(
            keys(&k.physical(0x02, Some("!"), none)),
            [(0x02, true), (0x02, false)]
        );
        assert_eq!(keys(&k.modifiers_changed(none)), [(LSHIFT, false)]);
        // Ctrl held nowhere (synthesized): let go of right after.
        assert_eq!(
            keys(&k.physical(0x2E, None, ctrl)),
            [(LCTRL, true), (0x2E, true), (0x2E, false), (LCTRL, false)]
        );
        // What has no key here goes as the character it is, also those the US layout has.
        let out = k.text("aф");
        assert_eq!(chars(&out), "aф");
        assert!(keys(&out).is_empty());
    }

    /// Issue #544: AltGr is the right Alt for the remote's layout, alone or with a key, and is let go of with the rest.
    #[test]
    fn altgr_is_a_key_of_its_own_for_the_remote_layout() {
        let mut k = Keyboard::new();
        k.by_key(true);
        let alt = Mods {
            alt: true,
            ..Mods::default()
        };
        k.set_altgr(true, true);
        assert_eq!(keys(&k.modifiers_changed(alt)), [(RALT, true)]);
        assert_eq!(
            keys(&k.physical(0x10, Some("@"), alt)),
            [(0x10, true), (0x10, false)]
        );
        assert_eq!(keys(&k.release_all()), [(RALT, false)]);
        k.modifiers_changed(alt);
        assert_eq!(keys(&k.modifiers_changed(Mods::default())), [(RALT, false)]);
        // Windows reports Ctrl with it.
        let both = Mods {
            control: true,
            ..alt
        };
        assert_eq!(keys(&k.modifiers_changed(both)), [(RALT, true)]);
        k.modifiers_changed(Mods::default());
        k.set_altgr(false, true);
        assert_eq!(keys(&k.modifiers_changed(alt)), [(LALT, true)]);
    }

    /// Issue #544: Caps Lock and Num Lock are told once per change; the server lets go of everything then, so what is held
    /// is pressed again.
    #[test]
    fn lock_keys_are_told_when_they_change() {
        let told = |out: &[Command]| -> Vec<(bool, bool)> {
            out.iter()
                .filter_map(|c| match c {
                    Command::SyncLocks { caps, num, .. } => Some((*caps, *num)),
                    _ => None,
                })
                .collect()
        };
        let mut k = Keyboard::new();
        assert_eq!(told(&k.locks(false, true)), [(false, true)]);
        assert!(k.locks(false, true).is_empty());
        k.modifiers_changed(Mods {
            shift: true,
            ..Mods::default()
        });
        let out = k.locks(true, true);
        assert_eq!(told(&out), [(true, true)]);
        assert_eq!(keys(&out), [(LSHIFT, true)]);
        k.begin_capture();
        assert_eq!(told(&k.locks(true, true)), [(true, true)], "a new capture");
    }

    /// Issue #462: the system's shortcut goes with its modifiers, whether or not the platform reported them yet, and as a
    /// whole press: its release can't get lost.
    #[test]
    fn a_shortcut_of_the_system_goes_as_a_whole_press() {
        const TAB: u16 = 0x0F;
        let none = Mods::default();
        let alt = Mods { alt: true, ..none };
        let mut k = Keyboard::new();
        assert_eq!(
            keys(&k.system(TAB, alt)),
            [(LALT, true), (TAB, true), (TAB, false)]
        );
        assert!(keys(&k.modifiers_changed(alt)).is_empty());
        let back = Mods { shift: true, ..alt };
        assert_eq!(
            keys(&k.system(TAB, back)),
            [(LSHIFT, true), (TAB, true), (TAB, false)]
        );
        assert_eq!(
            keys(&k.modifiers_changed(none)),
            [(LALT, false), (LSHIFT, false)]
        );
        // A Windows key whose release was lost doesn't turn it into another shortcut.
        k.raw(LWIN, true, false);
        assert!(k.holds_raw());
        let out = keys(&k.system(TAB, alt));
        let at = |key| out.iter().position(|k| *k == key).expect("sent");
        assert!(at((LWIN, false)) < at((TAB, true)), "{out:?}");
        assert!(!k.holds_raw());
    }

    /// Review RDP_WIN_KEY_462_R1 B1: Ctrl pressed while the hook held the Windows key is still held when that is up
    /// again, so the V that follows is Ctrl+V here too, and nothing is typed twice.
    #[test]
    fn modifiers_pressed_with_the_windows_key_are_known_afterwards() {
        let mut k = Keyboard::new();
        k.raw(LWIN, true, false);
        assert_eq!(keys(&k.raw(LCTRL, true, false)), [(LCTRL, true)]);
        k.raw(LWIN, false, false);
        let m = k.with_raw(Mods::default());
        assert!(m.control && !m.platform);
        assert_eq!(
            keys(&k.key_down("v", Some("v"), Mods::default())),
            [(0x2F, true), (0x2F, false)],
            "Ctrl stays down on the remote"
        );
        assert!(k.text("v").is_empty());
        assert_eq!(keys(&k.raw(LCTRL, false, false)), [(LCTRL, false)]);
        assert_eq!(k.with_raw(Mods::default()), Mods::default());
        // Either Shift keeps it held; the remote has one.
        k.raw(LWIN, true, false);
        assert_eq!(keys(&k.raw(0x36, true, false)), [(LSHIFT, true)]);
        assert!(keys(&k.raw(LSHIFT, true, false)).is_empty());
        assert!(keys(&k.raw(0x36, false, false)).is_empty());
        assert_eq!(keys(&k.raw(LSHIFT, false, false)), [(LSHIFT, false)]);
    }

    /// Review B3: a release the hook never saw. The first text or key that arrives proves it; the mouse doesn't press
    /// the Windows key again.
    #[test]
    fn a_lost_windows_key_release_ends_with_the_next_key() {
        for typed in [true, false] {
            let mut k = Keyboard::new();
            k.raw(LWIN, true, false);
            let out = if typed {
                k.text("e")
            } else {
                k.key_down("enter", None, Mods::default())
            };
            assert_eq!(
                keys(&out)[..3],
                [(LCTRL, true), (LCTRL, false), (LWIN, false)]
            );
            assert_eq!(keys(&out).len(), 5);
            assert!(keys(&k.pointer(Mods::default())).is_empty());
        }
    }

    #[test]
    fn chords_go_as_scancodes_with_modifiers() {
        let mut k = Keyboard::new();
        let ctrl = Mods {
            control: true,
            ..Mods::default()
        };
        // Ctrl held locally → held remotely; the chord is just the key.
        assert_eq!(keys(&k.modifiers_changed(ctrl)), vec![(LCTRL, true)]);
        let out = k.key_down("c", Some("c"), ctrl);
        assert_eq!(keys(&out), vec![(0x2E, true), (0x2E, false)]);
        assert!(chars(&out).is_empty());
        // Ctrl released locally → released remotely.
        assert_eq!(
            keys(&k.modifiers_changed(Mods::default())),
            vec![(LCTRL, false)]
        );
        // Cmd maps to the Windows key. A chord with no modifier event of its own (synthesized) carries its
        // modifier around the key only.
        let cmd = Mods {
            platform: true,
            ..Mods::default()
        };
        assert_eq!(
            keys(&k.key_down("r", Some("r"), cmd)),
            vec![(LWIN, true), (0x13, true), (0x13, false), (LWIN, false)]
        );
    }

    const CTRL: Mods = Mods {
        control: true,
        alt: false,
        shift: false,
        platform: false,
    };
    const SHIFT: Mods = Mods {
        control: false,
        alt: false,
        shift: true,
        platform: false,
    };

    /// What the remote holds after these commands (its modifier keys only).
    fn held_after(cmds: &[Command]) -> Mods {
        let mut m = Mods::default();
        for (code, down) in keys(cmds) {
            match code {
                LCTRL => m.control = down,
                LALT => m.alt = down,
                LSHIFT => m.shift = down,
                LWIN => m.platform = down,
                _ => {}
            }
        }
        m
    }

    /// QA B27 (BUG-118): synthesized input (automation, auto-type, the character viewer) has no modifier key events
    /// of its own, so the pane sees no ModifiersChanged. Ctrl+B then `%` (tmux's split) left Shift held on the
    /// remote; the next click and wheel turn there carried a Shift nobody held. A synthesized chord or shifted
    /// character releases what it pressed.
    #[test]
    fn synthesized_chords_and_shifted_text_leave_no_modifier_held() {
        let mut k = Keyboard::new();
        let mut all = Vec::new();
        let out = k.key_down("b", Some("b"), CTRL);
        assert_eq!(
            keys(&out),
            vec![(LCTRL, true), (0x30, true), (0x30, false), (LCTRL, false)]
        );
        all.extend(out);
        let out = k.text("%");
        assert_eq!(
            keys(&out),
            vec![(LSHIFT, true), (0x06, true), (0x06, false), (LSHIFT, false)]
        );
        all.extend(out);
        // A shifted word: Shift once around it.
        let out = k.text("AB");
        assert_eq!(
            keys(&out),
            vec![
                (LSHIFT, true),
                (0x1E, true),
                (0x1E, false),
                (0x30, true),
                (0x30, false),
                (LSHIFT, false)
            ]
        );
        all.extend(out);
        assert_eq!(held_after(&all), Mods::default());
        // The wheel turn after it goes out with nothing held, and needs nothing released first.
        assert!(k.pointer(Mods::default()).is_empty());
        assert_eq!(k.remote, Mods::default());
    }

    /// Modifiers the user really holds (the pane saw them change) stay held through keys and text, so Shift+click
    /// and Ctrl+drag on the remote still work.
    #[test]
    fn physically_held_modifiers_stay_held() {
        let mut k = Keyboard::new();
        assert_eq!(keys(&k.modifiers_changed(SHIFT)), vec![(LSHIFT, true)]);
        assert_eq!(
            keys(&k.text("A%")),
            vec![(0x1E, true), (0x1E, false), (0x06, true), (0x06, false)]
        );
        // A character that needs no Shift while Shift is held: up for it, and not tapped again (a lone modifier
        // tap means something on the remote); the next mouse event brings it back, so Shift+click works.
        assert_eq!(
            keys(&k.text("a")),
            vec![(LSHIFT, false), (0x1E, true), (0x1E, false)]
        );
        assert_eq!(keys(&k.pointer(SHIFT)), vec![(LSHIFT, true)], "Shift+click");
        assert!(keys(&k.pointer(SHIFT)).is_empty());
        assert_eq!(
            keys(&k.modifiers_changed(Mods::default())),
            vec![(LSHIFT, false)]
        );
        assert_eq!(keys(&k.modifiers_changed(CTRL)), vec![(LCTRL, true)]);
        assert_eq!(
            keys(&k.key_down("c", Some("c"), CTRL)),
            vec![(0x2E, true), (0x2E, false)]
        );
        assert!(keys(&k.pointer(CTRL)).is_empty(), "Ctrl+drag");
        assert_eq!(k.remote, CTRL);
    }

    /// A mouse event brings the remote to its own modifiers first: a held state the pane never saw released ends,
    /// and a modifier only the pointer event reports (pressed while another window had the keyboard) is held.
    #[test]
    fn a_pointer_event_carries_exactly_the_local_modifiers() {
        let mut k = Keyboard::new();
        let ctrl_shift = Mods {
            control: true,
            shift: true,
            ..Mods::default()
        };
        let _ = k.modifiers_changed(ctrl_shift);
        assert_eq!(
            keys(&k.pointer(Mods::default())),
            vec![(LCTRL, false), (LSHIFT, false)]
        );
        assert_eq!(keys(&k.pointer(SHIFT)), vec![(LSHIFT, true)]);
        // A shifted character typed meanwhile keeps the Shift the pointer reported as held.
        assert_eq!(keys(&k.text("X")), vec![(0x2D, true), (0x2D, false)]);
        // Focus loss releases everything and forgets what was held.
        assert_eq!(keys(&k.release_all()), vec![(LSHIFT, false)]);
        assert!(keys(&k.text("x")).iter().all(|(c, _)| !is_modifier(*c)));
    }

    #[test]
    fn altgr_text_is_unicode_and_releases_ctrl_alt() {
        let mut k = Keyboard::new();
        let altgr = Mods {
            control: true,
            alt: true,
            ..Mods::default()
        };
        let _ = k.modifiers_changed(altgr);
        let out = k.key_down("q", Some("@"), altgr);
        assert_eq!(chars(&out), "@");
        assert_eq!(keys(&out), vec![(LCTRL, false), (LALT, false)]);
    }

    #[test]
    fn named_keys_and_shift_arrows_are_scancodes() {
        let mut k = Keyboard::new();
        assert_eq!(
            keys(&k.key_down("enter", Some("\n"), Mods::default())),
            vec![(0x1C, true), (0x1C, false)]
        );
        assert_eq!(
            keys(&k.key_down("space", Some(" "), Mods::default())),
            vec![(0x39, true), (0x39, false)]
        );
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let _ = k.modifiers_changed(shift);
        assert_eq!(
            keys(&k.key_down("right", None, shift)),
            vec![(0xE04D, true), (0xE04D, false)]
        );
    }

    /// BUG-316: Cmd+H and Cmd+M belong to this Mac. The Cmd let go after them opened the Start menu over there.
    #[test]
    fn a_shortcut_of_this_computer_is_no_lone_windows_key() {
        let mut k = Keyboard::new();
        let cmd = Mods {
            platform: true,
            ..Mods::default()
        };
        let quiet = [(LCTRL, true), (LCTRL, false), (LWIN, false)];
        assert_eq!(keys(&k.modifiers_changed(cmd)), [(LWIN, true)]);
        assert_eq!(keys(&k.kept_here()), quiet);
        // Still held: nothing of it goes there, nor its release.
        assert!(keys(&k.modifiers_changed(cmd)).is_empty());
        assert!(keys(&k.modifiers_changed(Mods::default())).is_empty());
        // The next lone press is the remote's again.
        assert_eq!(keys(&k.modifiers_changed(cmd)), [(LWIN, true)]);
        assert_eq!(keys(&k.modifiers_changed(Mods::default())), [(LWIN, false)]);
        // The keyboard came here with Cmd held (Cmd+Tab): a chord still works, a release alone says nothing.
        assert!(keys(&k.kept_here()).is_empty());
        assert!(keys(&k.modifiers_changed(cmd)).is_empty());
        let out = keys(&k.key_down("r", Some("r"), cmd));
        assert_eq!(out.first(), Some(&(LWIN, true)));
        assert!(out.len() >= 3, "{out:?}");
        k.modifiers_changed(Mods::default());
        assert!(keys(&k.release_all()).is_empty(), "nothing is left held");
    }

    #[test]
    fn release_all_lets_go_of_every_modifier() {
        let mut k = Keyboard::new();
        let all = Mods {
            control: true,
            alt: true,
            shift: true,
            platform: true,
        };
        let _ = k.modifiers_changed(all);
        let out = k.release_all();
        let mut ups = keys(&out);
        ups.sort();
        assert_eq!(
            ups,
            vec![
                (LCTRL, false),
                (LSHIFT, false),
                (LALT, false),
                (LWIN, false)
            ]
        );
        assert!(matches!(out.last(), Some(Command::ReleaseAll)));
        // Nothing left to release.
        assert_eq!(keys(&k.release_all()), vec![]);
    }

    #[test]
    fn ctrl_alt_del_is_a_balanced_sequence() {
        let mut k = Keyboard::new();
        let seq = keys(&k.ctrl_alt_del());
        assert_eq!(
            seq,
            vec![
                (LCTRL, true),
                (LALT, true),
                (0xE053, true),
                (0xE053, false),
                (LALT, false),
                (LCTRL, false)
            ]
        );
    }

    /// What the pane does with one key-down while captured: text keys go to the OS text system (nothing sent
    /// now), everything else is sent as keys.
    fn press(k: &mut Keyboard, key: &str, key_char: Option<&str>, m: Mods) -> Vec<Command> {
        k.note_down(key);
        if is_text_key(key, key_char, m) {
            Vec::new()
        } else {
            k.key_down(key, key_char, m)
        }
    }

    /// One text key typed: its key-down, then the OS commit.
    fn type_key(
        k: &mut Keyboard,
        key: &str,
        key_char: &str,
        m: Mods,
        committed: &str,
    ) -> Vec<Command> {
        let mut out = press(k, key, Some(key_char), m);
        out.extend(k.text(committed));
        out
    }

    fn scancode_of(ch: char) -> Option<(u16, bool)> {
        scancode(&ch.to_string())
    }

    /// What a remote with the US layout types from these events: scancodes (with Shift as held) and Unicode.
    fn typed_on_us_remote(cmds: &[Command]) -> String {
        let mut shift = false;
        let mut out = String::new();
        for c in cmds {
            match c {
                Command::Key {
                    scancode: LSHIFT,
                    down,
                } => shift = *down,
                Command::Key {
                    scancode,
                    down: true,
                } => {
                    let ch = (' '..='~').find(|ch| {
                        let want = scancode_of(*ch);
                        // A capital is the letter key with Shift; other characters carry their own Shift.
                        want == Some((*scancode, shift))
                            || (ch.is_ascii_uppercase() == shift
                                && ch.is_ascii_alphabetic()
                                && want.map(|w| w.0) == Some(*scancode))
                    });
                    out.push(ch.unwrap_or('?'));
                }
                Command::Unicode { ch, down: true } => out.push(*ch),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn physical_letter_keys_go_as_scancodes() {
        // Windows consoles (cmd, PowerShell) ignore RDP Unicode events: real typing must be keys.
        let none = Mods::default();
        let shift = Mods {
            shift: true,
            ..none
        };
        let mut k = Keyboard::new();
        let mut sent = Vec::new();
        for ch in "get-process".chars() {
            let s = ch.to_string();
            sent.extend(type_key(&mut k, &s, &s, none, &s));
        }
        assert!(
            chars(&sent).is_empty(),
            "no Unicode for real keys: {sent:?}"
        );
        assert_eq!(typed_on_us_remote(&sent), "get-process");
        assert_eq!(keys(&sent)[..2], [(0x22, true), (0x22, false)]); // g
        // Shift held locally: the capital is the letter key; "!" is the 1 key.
        let _ = k.modifiers_changed(shift);
        let out = type_key(&mut k, "a", "A", shift, "A");
        assert_eq!(
            keys(&out),
            vec![(0x1E, true), (0x1E, false)],
            "Shift already held"
        );
        let out = type_key(&mut k, "1", "!", shift, "!");
        assert_eq!(keys(&out), vec![(0x02, true), (0x02, false)]);
        let _ = k.modifiers_changed(none);
        let out = type_key(&mut k, "a", "a", none, "a");
        assert_eq!(keys(&out), vec![(0x1E, true), (0x1E, false)]);
        // A capital typed without the local Shift key (Caps Lock): Shift is pressed on the remote around it...
        let out = type_key(&mut k, "a", "A", none, "A");
        assert_eq!(
            keys(&out),
            vec![(LSHIFT, true), (0x1E, true), (0x1E, false), (LSHIFT, false)]
        );
        assert_eq!(typed_on_us_remote(&out), "A");
        // ...so the next lowercase letter is just its key.
        let out = type_key(&mut k, "b", "b", none, "b");
        assert_eq!(keys(&out), vec![(0x30, true), (0x30, false)]);
        // A layout where the character sits elsewhere (German Shift+7 = "/"): the US "/" key, no Shift.
        let _ = k.modifiers_changed(shift);
        let out = type_key(&mut k, "/", "/", shift, "/");
        assert_eq!(
            keys(&out),
            vec![(LSHIFT, false), (0x35, true), (0x35, false)]
        );
        // AltGr text the US layout has ("@" on German AltGr+Q): Ctrl+Alt released, Shift+2.
        let altgr = Mods {
            control: true,
            alt: true,
            ..none
        };
        let _ = k.modifiers_changed(altgr);
        let out = type_key(&mut k, "q", "@", altgr, "@");
        assert_eq!(typed_on_us_remote(&out), "@");
        assert!(chars(&out).is_empty());
    }

    #[test]
    fn text_without_a_matching_key_still_goes_as_keys() {
        // Regression (seen live 2026-11-30): synthetic typing into PowerShell over RDP arrived as only its real
        // "a"s, because the rest went as Unicode events, which Windows consoles ignore.
        let none = Mods::default();
        let mut k = Keyboard::new();
        // Synthetic typing (macOS key code 0: GPUI reads key "a", the OS commits the real character).
        let mut sent = Vec::new();
        let line = "Get-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0; $p='a+b/c'; x_y \\ \"q\" |";
        for real in line.chars() {
            sent.extend(type_key(&mut k, "a", "a", none, &real.to_string()));
        }
        assert!(
            chars(&sent).is_empty(),
            "no Unicode for US characters: {sent:?}"
        );
        assert_eq!(typed_on_us_remote(&sent), line);
        // Dictation, text replacement, auto-type and the character viewer: no key-down at all.
        let mut k = Keyboard::new();
        let out = k.text("Hello, world: 1+1=2 / a_b");
        assert!(chars(&out).is_empty());
        assert_eq!(typed_on_us_remote(&out), "Hello, world: 1+1=2 / a_b");
        // "+", "/" and "_": their own keys, with Shift exactly when the US layout needs it.
        assert_eq!(
            keys(&k.text("+")),
            vec![(LSHIFT, true), (0x0D, true), (0x0D, false), (LSHIFT, false)]
        );
        assert_eq!(keys(&k.text("/")), vec![(0x35, true), (0x35, false)]);
        assert_eq!(
            keys(&k.text("_")),
            vec![(LSHIFT, true), (0x0C, true), (0x0C, false), (LSHIFT, false)]
        );
        assert_eq!(keys(&k.text("-")), vec![(0x0C, true), (0x0C, false)]);
    }

    #[test]
    fn characters_the_us_layout_lacks_go_as_unicode() {
        let none = Mods::default();
        let mut k = Keyboard::new();
        // IME commit (after a composition).
        k.composition_changed();
        assert_eq!(chars(&k.text("日本")), "日本");
        // A dead-key result: key "e", committed "é".
        assert_eq!(chars(&type_key(&mut k, "e", "e", none, "é")), "é");
        // Characters the US layout doesn't have (Russian layout): Unicode.
        let out = type_key(&mut k, "ф", "ф", none, "ф");
        assert_eq!(chars(&out), "ф");
        assert!(keys(&out).is_empty());
        assert_eq!(chars(&k.text("👍")), "👍");
        // Mixed text: keys and Unicode in order.
        assert_eq!(typed_on_us_remote(&k.text("café ok")), "café ok");
        // Unicode never carries Shift: released first.
        let shift = Mods {
            shift: true,
            ..none
        };
        let _ = k.modifiers_changed(shift);
        let out = k.text("Ж");
        assert_eq!(keys(&out), vec![(LSHIFT, false)]);
        assert_eq!(chars(&out), "Ж");
    }

    #[test]
    fn real_keys_chords_and_non_text_keys_stay_scancodes() {
        let none = Mods::default();
        let ctrl = Mods {
            control: true,
            ..none
        };
        let cmd = Mods {
            platform: true,
            ..none
        };
        let alt = Mods { alt: true, ..none };
        for (key, ch, m) in [
            ("backspace", None, none),
            ("enter", Some("\n"), none),
            ("tab", Some("\t"), none),
            ("space", Some(" "), none),
            ("escape", None, none),
            ("left", None, none),
            ("f5", None, none),
            ("c", Some("c"), ctrl),
            ("r", Some("r"), cmd),
            ("f", Some("ƒ"), alt),
        ] {
            assert!(!is_text_key(key, ch, m), "{key} {m:?}");
        }
        // AltGr text and plain letters are text.
        let altgr = Mods {
            control: true,
            alt: true,
            ..none
        };
        assert!(is_text_key("q", Some("@"), altgr));
        assert!(is_text_key("a", Some("a"), none));
        let mut k = Keyboard::new();
        assert_eq!(
            keys(&press(&mut k, "backspace", None, none)),
            vec![(0x0E, true), (0x0E, false)]
        );
        assert_eq!(
            keys(&press(&mut k, "c", Some("c"), ctrl)),
            vec![(LCTRL, true), (0x2E, true), (0x2E, false), (LCTRL, false)]
        );
    }

    #[test]
    fn text_commits_never_carry_control_characters_and_are_never_cut() {
        let mut k = Keyboard::new();
        assert!(k.text("\u{8}\r\n\u{1b}").is_empty());
        assert_eq!(typed_on_us_remote(&k.text("a\nb")), "ab");
        // The owner's 152-character line, and far more: all of it.
        let long: String = "The quick brown fox jumps over the lazy dog 0123456789. "
            .chars()
            .cycle()
            .take(1500)
            .collect();
        assert_eq!(typed_on_us_remote(&k.text(&long)), long);
    }

    #[test]
    fn a_key_sent_as_a_key_is_not_typed_again_as_text() {
        // Windows posts WM_CHAR for every key-down, also for Space, which already went as a scancode.
        let mut k = Keyboard::new();
        let out = press(&mut k, "space", Some(" "), Mods::default());
        assert_eq!(keys(&out), vec![(0x39, true), (0x39, false)]);
        assert!(k.text(" ").is_empty());
        // Only that one echo is dropped: the same text later (dictation, the character viewer) is sent.
        assert_eq!(typed_on_us_remote(&k.text(" ")), " ");
        // Different text right after a key is never dropped.
        let _ = press(&mut k, "space", Some(" "), Mods::default());
        assert_eq!(typed_on_us_remote(&k.text("hello")), "hello");
        // A text key in between ends the window.
        let _ = press(&mut k, "space", Some(" "), Mods::default());
        let _ = press(&mut k, "a", Some("a"), Mods::default());
        assert_eq!(typed_on_us_remote(&k.text(" ")), " ");
    }

    #[test]
    fn rapid_repeats_lose_no_press_even_when_a_key_down_is_dropped() {
        let none = Mods::default();
        let mut k = Keyboard::new();
        k.begin_capture();
        let mut sent = Vec::new();
        for i in 0..7 {
            // The fourth key-down never reaches the pane (swallowed by the platform); its key-up does.
            if i != 3 {
                sent.extend(press(&mut k, "backspace", None, none));
            }
            sent.extend(k.key_up("backspace", none));
        }
        let presses = keys(&sent).iter().filter(|e| **e == (0x0E, true)).count();
        let releases = keys(&sent).iter().filter(|e| **e == (0x0E, false)).count();
        assert_eq!((presses, releases), (7, 7));
        // Auto-repeat: many key-downs, one key-up: no extra press.
        let mut sent = Vec::new();
        for _ in 0..5 {
            sent.extend(press(&mut k, "backspace", None, none));
        }
        sent.extend(k.key_up("backspace", none));
        assert_eq!(
            keys(&sent).iter().filter(|e| **e == (0x0E, true)).count(),
            5
        );
    }

    #[test]
    fn a_key_up_never_replays_a_press_the_pane_did_not_own() {
        let none = Mods::default();
        let mut k = Keyboard::new();
        k.begin_capture();
        // Enter pressed before capture (it is what captured the keyboard): its key-up sends nothing.
        assert!(k.key_up("enter", none).is_empty());
        // Text keys are never replayed (the text is unknown).
        let _ = press(&mut k, "a", Some("a"), none);
        assert!(k.key_up("a", none).is_empty());
        assert!(k.key_up("a", none).is_empty());
        // Chords are never replayed.
        let ctrl = Mods {
            control: true,
            ..none
        };
        let _ = press(&mut k, "delete", None, ctrl);
        let _ = k.key_up("delete", ctrl);
        assert!(k.key_up("delete", ctrl).is_empty());
        // A new capture (or focus loss) forgets what was seen.
        let _ = press(&mut k, "backspace", None, none);
        let _ = k.key_up("backspace", none);
        let _ = k.release_all();
        assert!(k.key_up("backspace", none).is_empty());
    }

    #[test]
    fn fit_letterboxes_and_maps_points() {
        // 1000x500 pane, 1000x1000 desktop: drawn 500x500 centred.
        let f = Fit::new(1000.0, 500.0, 1000, 1000);
        assert_eq!((f.x, f.y, f.w, f.h), (250.0, 0.0, 500.0, 500.0));
        assert_eq!(f.to_remote(250.0, 0.0), (0, 0));
        assert_eq!(f.to_remote(500.0, 250.0), (500, 500));
        // Outside the picture: clamped to the edge.
        assert_eq!(f.to_remote(0.0, 0.0), (0, 0));
        assert_eq!(f.to_remote(2000.0, 2000.0), (999, 999));
        assert!(f.contains(300.0, 10.0) && !f.contains(100.0, 10.0));
        // Matching size: 1:1.
        let f = Fit::new(800.0, 600.0, 800, 600);
        assert_eq!((f.x, f.y, f.w, f.h), (0.0, 0.0, 800.0, 600.0));
        assert_eq!(f.to_remote(799.5, 0.0), (799, 0));
    }

    #[test]
    fn wheel_notches_and_pixels() {
        let mut w = Wheel::default();
        let out = w.scroll(0.0, 1.0, true);
        assert!(matches!(
            out.as_slice(),
            [Command::Wheel {
                vertical: true,
                units: 120
            }]
        ));
        // Three notches at once are split into ≤255 steps.
        let total: i32 = w
            .scroll(0.0, -3.0, true)
            .iter()
            .map(|c| match c {
                Command::Wheel { units, .. } => i32::from(*units),
                _ => 0,
            })
            .sum();
        assert_eq!(total, -360);
        // Tiny trackpad deltas accumulate.
        assert!(w.scroll(0.0, 0.2, false).is_empty());
        let out = w.scroll(0.0, 40.0, false);
        let total: i32 = out
            .iter()
            .map(|c| match c {
                Command::Wheel { units, .. } => i32::from(*units),
                _ => 0,
            })
            .sum();
        assert_eq!(total, 120);
    }

    /// "Type the clipboard": Enter and Tab as keys, other control characters not at all, nothing held afterwards.
    #[test]
    fn typed_characters() {
        let mut k = Keyboard::default();
        let codes = |v: Vec<Command>| {
            (v.iter())
                .filter_map(|c| match c {
                    Command::Key { scancode, down } => Some((*scancode, *down)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let enter = scancode("enter").expect("enter").0;
        assert_eq!(codes(k.typed('\n')), [(enter, true), (enter, false)]);
        assert_eq!(codes(k.typed('A')).len(), 4, "Shift, the key, and both up");
        assert!(k.typed('\u{1b}').is_empty());
        assert_eq!(k.typed('\u{44f}').len(), 2);
    }
}
