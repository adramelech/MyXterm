//! Keystroke → bytes for the PTY (xterm conventions). Pure and unit-tested; the views call it (the desktop app's
//! terminal view and the administrator window of issue #360, which shares this encoder rather than a copy).
//! App shortcuts (Cmd on macOS) never reach this function: the terminal owns every Ctrl/Alt key (UI_SPEC §6).
//! The key names are GPUI's; nothing here depends on GPUI.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    /// xterm modifier parameter: 1 + shift + 2·alt + 4·ctrl (only used when > 1).
    pub(crate) fn param(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

/// `key` is GPUI's key name ("a", "enter", "up", "f5"…), `key_char` the typed text if any.
/// `option_as_meta`: when true, Alt/Option sends ESC + key instead of the composed character.
pub fn to_bytes(
    key: &str,
    key_char: Option<&str>,
    m: Mods,
    app_cursor: bool,
    option_as_meta: bool,
) -> Option<Vec<u8>> {
    let csi = |final_: &str, m: Mods| -> Vec<u8> {
        if m.param() > 1 {
            format!("\x1b[1;{}{final_}", m.param()).into_bytes()
        } else {
            format!("\x1b[{final_}").into_bytes()
        }
    };
    let ss3_or_csi = |final_: &str, m: Mods| -> Vec<u8> {
        if m.param() == 1 && app_cursor {
            format!("\x1bO{final_}").into_bytes()
        } else {
            csi(final_, m)
        }
    };
    let tilde = |n: u8, m: Mods| -> Vec<u8> {
        if m.param() > 1 {
            format!("\x1b[{n};{}~", m.param()).into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let bytes = match key {
        "enter" => {
            if m.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        "backspace" => {
            if m.ctrl {
                vec![0x08]
            } else if m.alt {
                b"\x1b\x7f".to_vec()
            } else {
                vec![0x7f]
            }
        }
        "tab" => {
            if m.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        "escape" => vec![0x1b],
        "space" if m.ctrl => vec![0x00],
        "space" if m.alt && option_as_meta => b"\x1b ".to_vec(),
        "up" => ss3_or_csi("A", m),
        "down" => ss3_or_csi("B", m),
        "right" => ss3_or_csi("C", m),
        "left" => ss3_or_csi("D", m),
        "home" => ss3_or_csi("H", m),
        "end" => ss3_or_csi("F", m),
        "pageup" => tilde(5, m),
        "pagedown" => tilde(6, m),
        "insert" => tilde(2, m),
        "delete" => tilde(3, m),
        "f1" => ss3_or_fkey("P", m),
        "f2" => ss3_or_fkey("Q", m),
        "f3" => ss3_or_fkey("R", m),
        "f4" => ss3_or_fkey("S", m),
        "f5" => tilde(15, m),
        "f6" => tilde(17, m),
        "f7" => tilde(18, m),
        "f8" => tilde(19, m),
        "f9" => tilde(20, m),
        "f10" => tilde(21, m),
        "f11" => tilde(23, m),
        "f12" => tilde(24, m),
        _ => {
            if m.ctrl
                && let Some(b) = ctrl_byte(key)
            {
                return Some(if m.alt { vec![0x1b, b] } else { vec![b] });
            }
            if m.alt && option_as_meta && key.chars().count() == 1 {
                let mut v = vec![0x1b];
                // Windows names a key by its capital outside a-z ("Ж").
                let c = if m.shift {
                    key.to_uppercase()
                } else {
                    key.to_lowercase()
                };
                v.extend_from_slice(c.as_bytes());
                return Some(v);
            }
            return key_char
                .filter(|s| !s.is_empty())
                .map(|s| s.as_bytes().to_vec());
        }
    };
    Some(bytes)
}

/// What the terminal does with a key-down ([`route`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Leave the key to the OS text-input system: it arrives as committed text (EntityInputHandler), which is right
    /// for every layout, dead keys, IME and AltGr.
    Text,
    /// Send these bytes to the PTY / channel.
    Bytes(Vec<u8>),
    /// Nothing to send (a lone modifier, a key without text).
    Nothing,
}

/// The terminal's decision for one key-down, in the order the view applies it: AltGr text first (BUG-067), then
/// plain text, then the xterm encoding of [`to_bytes`]. `ctrl_alt_is_altgr` is the desktop app's `platform::CTRL_ALT_IS_ALTGR`
/// (Windows); it is a parameter so the Windows rule is tested on every host.
pub fn route(
    key: &str,
    key_char: Option<&str>,
    m: Mods,
    app_cursor: bool,
    option_as_meta: bool,
    ctrl_alt_is_altgr: bool,
) -> Route {
    if is_altgr_text(key, key_char, m, ctrl_alt_is_altgr) || is_plain_text(key, m, option_as_meta) {
        return Route::Text;
    }
    // Windows: Alt+Space opens the window's own menu (Move, Size, Close); a terminal leaves it to the system.
    if ctrl_alt_is_altgr && key == "space" && m.alt && !m.ctrl {
        return Route::Nothing;
    }
    // Windows: AltGr with a key that has no such character (German AltGr+ö) types nothing, never ESC and the key.
    if ctrl_alt_is_altgr && m.ctrl && m.alt && key.chars().count() == 1 && ctrl_byte(key).is_none()
    {
        return Route::Nothing;
    }
    match to_bytes(key, key_char, m, app_cursor, option_as_meta) {
        Some(b) => Route::Bytes(b),
        None => Route::Nothing,
    }
}

/// BUG-067: a Ctrl+Alt key-down that carries a printable character is the layout's AltGr level, not a chord.
///
/// Windows reports AltGr as Ctrl+Alt (left Ctrl + right Alt), and GPUI's keystroke can't tell the sides apart. GPUI's
/// Windows backend fills `key_char` with what `ToUnicode` gives for the full keyboard state (German AltGr+Q: "@",
/// Polish programmer AltGr+A: "ą") and leaves it empty when the layout has no character for the chord or only a
/// control code (US Ctrl+Alt+Q). So, like Windows Terminal (which treats any Ctrl+Alt chord that yields a character as
/// AltGr), a printable `key_char` with Ctrl and Alt down is text, never ESC + a control byte. Named keys (Enter,
/// arrows, F-keys, Space …) keep their encodings. Only where `ctrl_alt_is_altgr` (Windows): macOS Option and Linux's
/// level-3 shift arrive without Ctrl, so plain text already covers them, and their Ctrl+Alt chords stay chords.
pub fn is_altgr_text(key: &str, key_char: Option<&str>, m: Mods, ctrl_alt_is_altgr: bool) -> bool {
    ctrl_alt_is_altgr
        && m.ctrl
        && m.alt
        && key != "space"
        && !SPECIAL.contains(&key)
        && key_char.is_some_and(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

/// Keys [`to_bytes`] always encodes itself (they type no text of their own).
const SPECIAL: &[&str] = &[
    "enter",
    "backspace",
    "tab",
    "escape",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "insert",
    "delete",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// True when the key should be left to the OS text-input system (it produces ordinary text):
/// no Ctrl, no Meta-mode Alt, and not one of the control/navigation keys handled by [`to_bytes`].
pub fn is_plain_text(key: &str, m: Mods, option_as_meta: bool) -> bool {
    !m.ctrl && !(m.alt && option_as_meta) && !SPECIAL.contains(&key)
}

fn ss3_or_fkey(final_: &str, m: Mods) -> Vec<u8> {
    if m.param() > 1 {
        format!("\x1b[1;{}{final_}", m.param()).into_bytes()
    } else {
        format!("\x1bO{final_}").into_bytes()
    }
}

/// Ctrl + key → C0 control byte (Ctrl-A = 0x01 … Ctrl-Z = 0x1a, Ctrl-[ = ESC, Ctrl-\ ] ^ _ ?;
/// Ctrl-/ is Ctrl-_ as in xterm: undo in readline, Emacs and nano).
fn ctrl_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '/' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// The codes a device expects from F1 to F12 (TERM-016).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FunctionKeys {
    /// As xterm sends them: ESC O P for F1.
    #[default]
    Xterm,
    /// F1 to F4 are ESC [ 11 ~ to ESC [ 14 ~, as on a VT220 and in PuTTY.
    Vt220,
    /// F1 to F5 are ESC [ [ A to ESC [ [ E, as on the console of Linux.
    Linux,
    /// F1 to F12 are ESC [ M to ESC [ X, with codes of their own for Shift and Ctrl, as on the console of SCO Unix.
    Sco,
}

impl FunctionKeys {
    /// This set's code for F`n` with `param`, xterm's number for the modifiers (1: none). `None`: as xterm has it.
    fn code(self, n: usize, param: u8) -> Option<Vec<u8>> {
        /// F1 to F12, then the same with Shift, with Ctrl, with both.
        const SCO: &[u8; 48] = b"MNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz@[\\]^_`{";
        let sco = |row: usize| Some(vec![0x1b, b'[', SCO[row * 12 + n - 1]]);
        match (self, param) {
            (FunctionKeys::Vt220, 1) if n <= 4 => Some(format!("\x1b[{}~", 10 + n).into_bytes()),
            (FunctionKeys::Linux, 1) if n <= 5 => Some(vec![0x1b, b'[', b'[', b'@' + n as u8]),
            (FunctionKeys::Sco, 1) => sco(0),
            (FunctionKeys::Sco, 2) => sco(1),
            (FunctionKeys::Sco, 5) => sco(2),
            (FunctionKeys::Sco, 6) => sco(3),
            _ => None,
        }
    }
}

/// The function key at the start of `b` as [`to_bytes`] writes it: its number, xterm's number for the modifiers, and how
/// many bytes it has.
fn function_key(b: &[u8]) -> Option<(usize, u8, usize)> {
    let first = |c: u8| {
        (b'P'..=b'S')
            .contains(&c)
            .then(|| usize::from(c - b'P') + 1)
    };
    if let [0x1b, b'O', c, ..] = b {
        return first(*c).map(|n| (n, 1, 3));
    }
    let rest = b.strip_prefix(b"\x1b[")?;
    let end = rest
        .iter()
        .take(6)
        .position(|c| !matches!(c, b'0'..=b'9' | b';'))?;
    let (numbers, last) = (std::str::from_utf8(&rest[..end]).ok()?, rest[end]);
    let (key, param) = match numbers.split_once(';') {
        Some((k, p)) => (k, p.parse().ok()?),
        None => (numbers, 1),
    };
    let n = match (last, key) {
        (b'~', _) => {
            [15, 17, 18, 19, 20, 21, 23, 24]
                .iter()
                .position(|c| key.parse() == Ok(*c))?
                + 5
        }
        (c, "1") if param > 1 => first(c)?,
        _ => return None,
    };
    Some((n, param, 2 + end + 1))
}

/// What a device expects from keys that don't send the same everywhere (TERM-016).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeviceKeys {
    /// Backspace is Ctrl+H (0x08), and Ctrl+Backspace is DEL (0x7F), instead of the other way round.
    pub backspace_is_ctrl_h: bool,
    /// Delete is DEL (0x7F) instead of ESC [ 3 ~.
    pub delete_is_del: bool,
    pub function: FunctionKeys,
}

impl DeviceKeys {
    /// What goes out for `bytes`, which are one or more presses of one key. Anything else, text above all, stays as
    /// it is: only a write that is nothing but the key is one. Each pane applies its own when several are typed into.
    pub fn sent(self, bytes: &[u8]) -> Option<Vec<u8>> {
        let only = |key: &[u8]| {
            !bytes.is_empty()
                && bytes.len().is_multiple_of(key.len())
                && bytes.chunks(key.len()).all(|c| c == key)
        };
        if self.backspace_is_ctrl_h && (only(&[0x7f]) || only(&[0x08])) {
            return Some(
                bytes
                    .iter()
                    .map(|b| if *b == 0x08 { 0x7f } else { 0x08 })
                    .collect(),
            );
        }
        let delete = b"\x1b[3~";
        if self.delete_is_del && only(delete) {
            return Some(vec![0x7f; bytes.len() / delete.len()]);
        }
        if self.function == FunctionKeys::Xterm {
            return None;
        }
        let (n, param, len) = function_key(bytes)?;
        let code = self.function.code(n, param)?;
        only(&bytes[..len]).then(|| code.repeat(bytes.len() / len))
    }
}

/// Where the text an input method is composing is drawn: the column it starts in, and the part of it that is shown.
/// It starts at the cursor, moves left when it wouldn't fit before the right edge, and when it is wider than the whole
/// screen only its end is shown, where the person types.
pub fn preedit(text: &str, cursor_col: u16, cols: u16) -> (u16, &str) {
    let cols = usize::from(cols.max(1));
    let width = |c: char| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
    let mut cells: usize = text.chars().map(width).sum();
    let mut from = 0;
    for (i, c) in text.char_indices() {
        // A mark without a width of its own goes with the letter it belongs to.
        if cells <= cols && width(c) > 0 {
            from = i;
            break;
        }
        cells -= width(c);
        from = i + c.len_utf8();
    }
    let start = usize::from(cursor_col).min(cols - cells.min(cols));
    (u16::try_from(start).unwrap_or(0), &text[from..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(key: &str, ch: Option<&str>, m: Mods) -> Vec<u8> {
        to_bytes(key, ch, m, false, false).expect("mapped")
    }
    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
    };

    #[test]
    fn printable_and_basic_keys() {
        assert_eq!(b("a", Some("a"), NONE), b"a");
        assert_eq!(b("enter", None, NONE), b"\r");
        assert_eq!(b("backspace", None, NONE), vec![0x7f]);
        assert_eq!(
            b(
                "tab",
                None,
                Mods {
                    shift: true,
                    ..NONE
                }
            ),
            b"\x1b[Z"
        );
        assert_eq!(b("escape", None, NONE), vec![0x1b]);
        assert_eq!(b("é", Some("é"), NONE), "é".as_bytes());
    }

    /// TERM-012: what is being composed stays on the screen, at the cursor, wherever that is.
    #[test]
    fn composed_text_is_shown_whole_at_the_right_edge() {
        assert_eq!(preedit("にほん", 10, 80), (10, "にほん"));
        assert_eq!(preedit("にほん", 74, 80), (74, "にほん"));
        assert_eq!(preedit("にほん", 78, 80), (74, "にほん"));
        assert_eq!(preedit("にほん", 0, 5), (0, "ほん"));
        assert_eq!(preedit("e\u{301}tu", 0, 2), (0, "tu"));
        assert_eq!(preedit("ab", 3, 2), (0, "ab"));
        assert_eq!(preedit("", 3, 80), (3, ""));
        assert_eq!(preedit("漢", 0, 1), (0, ""));
    }

    #[test]
    fn erase_keys_send_what_the_device_expects() {
        let own = |backspace_is_ctrl_h, delete_is_del| DeviceKeys {
            backspace_is_ctrl_h,
            delete_is_del,
            ..DeviceKeys::default()
        };
        let both = own(true, true);
        for (bytes, want) in [
            (&b"\x7f"[..], &b"\x08"[..]),
            (b"\x7f\x7f\x7f", b"\x08\x08\x08"),
            (b"\x08", b"\x7f"),
            (b"\x1b[3~", b"\x7f"),
            (b"\x1b[3~\x1b[3~", b"\x7f\x7f"),
        ] {
            assert_eq!(both.sent(bytes).as_deref(), Some(want));
            assert_eq!(DeviceKeys::default().sent(bytes), None);
        }
        // Text that only holds such a byte, Delete with Shift, an arrow.
        for bytes in [&b""[..], b"a\x7f", b"\x1b[3;2~", b"\x1b[A", b"\x1b\x7f"] {
            assert_eq!(both.sent(bytes), None, "{bytes:?}");
        }
        assert_eq!(own(false, true).sent(b"\x7f"), None);
        assert_eq!(own(true, false).sent(b"\x1b[3~"), None);
    }

    #[test]
    fn function_keys_as_the_device_knows_them() {
        let sent = |set, key: &str, m: Mods| {
            let bytes = b(key, None, m);
            let keys = DeviceKeys {
                function: set,
                ..DeviceKeys::default()
            };
            let out = keys.sent(&bytes);
            // A key held down comes as several presses at once.
            assert_eq!(
                keys.sent(&bytes.repeat(3)),
                out.as_ref().map(|o| o.repeat(3))
            );
            String::from_utf8(out.unwrap_or(bytes)).expect("text")
        };
        let shift = Mods {
            shift: true,
            ..NONE
        };
        let ctrl = Mods { ctrl: true, ..NONE };
        let both = Mods {
            ctrl: true,
            ..shift
        };
        let all = |set, m| -> Vec<String> {
            (1..=12)
                .map(|n| sent(set, &format!("f{n}"), m).replace('\x1b', "^"))
                .collect()
        };
        use FunctionKeys::*;
        let high = "^[17~ ^[18~ ^[19~ ^[20~ ^[21~ ^[23~ ^[24~";
        for (set, first) in [
            (Xterm, "^OP ^OQ ^OR ^OS ^[15~"),
            (Vt220, "^[11~ ^[12~ ^[13~ ^[14~ ^[15~"),
            (Linux, "^[[A ^[[B ^[[C ^[[D ^[[E"),
        ] {
            assert_eq!(all(set, NONE).join(" "), format!("{first} {high}"));
            assert_eq!(all(set, shift), all(Xterm, shift));
        }
        for (m, want) in [
            (NONE, "MNOPQRSTUVWX"),
            (shift, "YZabcdefghij"),
            (ctrl, "klmnopqrstuv"),
            (both, "wxyz@[\\]^_`{"),
        ] {
            let want: Vec<String> = want.chars().map(|c| format!("^[{c}")).collect();
            assert_eq!(all(Sco, m), want);
        }
        // Everything that is no function key stays: arrows, Home, Delete, text, two keys at once.
        for bytes in [
            &b""[..],
            b"a",
            b"\x1b",
            b"\x1b[",
            b"\x1b[A",
            b"\x1bOA",
            b"\x1b[1;5A",
            b"\x1b[H",
            b"\x1b[3~",
            b"\x1b[15",
            b"\x1b[15;999~",
            b"\x1bOP\x1bOQ",
            b"\x1bOPls",
            b"\x1b[111111111111~",
        ] {
            for function in [Vt220, Linux, Sco] {
                let keys = DeviceKeys {
                    function,
                    ..DeviceKeys::default()
                };
                assert_eq!(keys.sent(bytes), None, "{bytes:?}");
            }
        }
    }

    #[test]
    fn control_keys() {
        let c = Mods { ctrl: true, ..NONE };
        assert_eq!(b("c", Some("c"), c), vec![0x03]);
        assert_eq!(b("d", None, c), vec![0x04]);
        assert_eq!(b("[", None, c), vec![0x1b]);
        assert_eq!(b("space", None, c), vec![0x00]);
        assert_eq!(b("/", Some("/"), c), vec![0x1f]);
        assert_eq!(
            b(
                "r",
                None,
                Mods {
                    ctrl: true,
                    alt: true,
                    shift: false
                }
            ),
            vec![0x1b, 0x12]
        );
    }

    #[test]
    fn cursor_keys_normal_app_and_modified() {
        assert_eq!(b("up", None, NONE), b"\x1b[A");
        assert_eq!(
            to_bytes("up", None, NONE, true, false).expect("mapped"),
            b"\x1bOA"
        );
        assert_eq!(b("right", None, Mods { ctrl: true, ..NONE }), b"\x1b[1;5C");
        assert_eq!(
            b(
                "left",
                None,
                Mods {
                    shift: true,
                    ..NONE
                }
            ),
            b"\x1b[1;2D"
        );
        assert_eq!(b("pageup", None, NONE), b"\x1b[5~");
        assert_eq!(b("delete", None, NONE), b"\x1b[3~");
    }

    #[test]
    fn function_keys() {
        assert_eq!(b("f1", None, NONE), b"\x1bOP");
        assert_eq!(b("f5", None, NONE), b"\x1b[15~");
        assert_eq!(b("f12", None, NONE), b"\x1b[24~");
        assert_eq!(
            b(
                "f1",
                None,
                Mods {
                    shift: true,
                    ..NONE
                }
            ),
            b"\x1b[1;2P"
        );
    }

    /// Issue #463: nano's Alt shortcuts as Windows and Linux report the keys (a shifted digit is its character, without
    /// Shift). Alt+Space is ESC and a space, but on Windows it stays the window menu's.
    #[test]
    fn alt_keys_reach_the_program_as_escape_and_the_key() {
        let alt = Mods {
            alt: true,
            ..Mods::default()
        };
        let shifted = Mods { shift: true, ..alt };
        for (key, ch, m, want) in [
            ("#", "#", alt, "\x1b#"),
            ("3", "3", alt, "\x1b3"),
            ("u", "u", alt, "\x1bu"),
            ("a", "A", shifted, "\x1bA"),
            ("ä", "ä", alt, "\x1bä"),
            // As Windows names it on a Russian layout.
            ("Ж", "ж", alt, "\x1bж"),
            ("Ж", "Ж", shifted, "\x1bЖ"),
        ] {
            for windows in [false, true] {
                assert_eq!(
                    route(key, Some(ch), m, false, true, windows),
                    Route::Bytes(want.as_bytes().to_vec()),
                    "{key}"
                );
            }
        }
        let space = |windows| route("space", Some(" "), alt, false, true, windows);
        assert_eq!(space(false), Route::Bytes(b"\x1b ".to_vec()));
        assert_eq!(space(true), Route::Nothing);
    }

    /// Issue #463 review: with Alt as Meta on (the default off macOS) a Windows AltGr character is still text, and
    /// AltGr with a key that has none sends nothing.
    #[test]
    fn altgr_stays_text_while_alt_is_meta() {
        let altgr = Mods {
            ctrl: true,
            alt: true,
            ..Mods::default()
        };
        for (key, ch) in [("q", "@"), ("é", "~"), ("a", "ą"), ("e", "€")] {
            assert_eq!(
                route(key, Some(ch), altgr, false, true, true),
                Route::Text,
                "{key}"
            );
        }
        for key in ["ö", "Ö", ",", ";"] {
            assert_eq!(
                route(key, None, altgr, false, true, true),
                Route::Nothing,
                "{key}"
            );
        }
        // Ctrl+Alt with a letter that has a control byte stays a chord.
        assert_eq!(
            route("w", None, altgr, false, true, true),
            Route::Bytes(b"\x1b\x17".to_vec())
        );
    }

    #[test]
    fn option_as_meta_vs_composed_characters() {
        let alt = Mods { alt: true, ..NONE };
        // macOS default: Option composes characters.
        assert_eq!(
            to_bytes("s", Some("ß"), alt, false, false).expect("mapped"),
            "ß".as_bytes()
        );
        // Option-as-Meta: ESC prefix.
        assert_eq!(
            to_bytes("b", Some("∫"), alt, false, true).expect("mapped"),
            b"\x1bb"
        );
    }

    #[test]
    fn plain_text_goes_to_the_input_system() {
        assert!(is_plain_text("a", NONE, false));
        assert!(is_plain_text("space", NONE, false));
        assert!(
            is_plain_text("s", Mods { alt: true, ..NONE }, false),
            "Option composes text by default"
        );
        assert!(
            !is_plain_text("s", Mods { alt: true, ..NONE }, true),
            "Option-as-Meta is a chord"
        );
        assert!(!is_plain_text("c", Mods { ctrl: true, ..NONE }, false));
        assert!(!is_plain_text("enter", NONE, false));
        assert!(!is_plain_text("up", NONE, false));
    }

    #[test]
    fn unknown_keys_without_text_send_nothing() {
        assert_eq!(to_bytes("shift", None, NONE, false, false), None);
        assert_eq!(
            route(
                "shift",
                None,
                Mods { ctrl: true, ..NONE },
                false,
                false,
                true
            ),
            Route::Nothing
        );
    }

    const CTRL_ALT: Mods = Mods {
        ctrl: true,
        alt: true,
        shift: false,
    };

    /// The terminal's decision for a key-down as GPUI's Windows backend delivers it (Ctrl+Alt for AltGr, `key` from
    /// `MapVirtualKeyW`, `key_char` from `ToUnicode` with the full keyboard state), with Option-as-Meta off.
    fn windows(key: &str, key_char: Option<&str>, m: Mods) -> Route {
        route(key, key_char, m, false, false, true)
    }

    /// BUG-067: AltGr characters on Windows are typed text, never ESC + a control byte. RC5 QA on German QWERTZ got
    /// ^Q for AltGr+Q, ^_ for AltGr+7, ^H for AltGr+8, ^E for AltGr+E. Fails while Ctrl+Alt+key is always a chord.
    #[test]
    fn windows_altgr_characters_are_text() {
        let shift_ctrl_alt = Mods {
            shift: true,
            ..CTRL_ALT
        };
        let cases: &[(&str, &str, &str, Mods)] = &[
            // German QWERTZ: the nine keys of the QA report, and µ.
            ("de", "q", "@", CTRL_ALT),
            ("de", "ß", "\\", CTRL_ALT),
            ("de", "7", "{", CTRL_ALT),
            ("de", "8", "[", CTRL_ALT),
            ("de", "9", "]", CTRL_ALT),
            ("de", "0", "}", CTRL_ALT),
            ("de", "<", "|", CTRL_ALT),
            ("de", "+", "~", CTRL_ALT),
            ("de", "e", "€", CTRL_ALT),
            ("de", "m", "µ", CTRL_ALT),
            // French AZERTY: the digit row's unshifted characters are the keys GPUI names.
            ("fr", "à", "@", CTRL_ALT),
            ("fr", "(", "[", CTRL_ALT),
            ("fr", ")", "]", CTRL_ALT),
            ("fr", "'", "{", CTRL_ALT),
            ("fr", "=", "}", CTRL_ALT),
            ("fr", "-", "|", CTRL_ALT),
            ("fr", "_", "\\", CTRL_ALT),
            ("fr", "\"", "#", CTRL_ALT),
            ("fr", "e", "€", CTRL_ALT),
            // Polish programmer: letters with diacritics, capitals with Shift.
            ("pl", "a", "ą", CTRL_ALT),
            ("pl", "c", "ć", CTRL_ALT),
            ("pl", "e", "ę", CTRL_ALT),
            ("pl", "l", "ł", CTRL_ALT),
            ("pl", "n", "ń", CTRL_ALT),
            ("pl", "o", "ó", CTRL_ALT),
            ("pl", "s", "ś", CTRL_ALT),
            ("pl", "x", "ź", CTRL_ALT),
            ("pl", "z", "ż", CTRL_ALT),
            ("pl", "u", "€", CTRL_ALT),
            ("pl", "a", "Ą", shift_ctrl_alt),
        ];
        for &(layout, key, ch, m) in cases {
            assert_eq!(
                windows(key, Some(ch), m),
                Route::Text,
                "{layout} AltGr+{key} must type {ch}"
            );
            assert!(is_altgr_text(key, Some(ch), m, true), "{layout} {key}");
        }
        // The exact failure: AltGr+A on Polish must not become ESC ^A (or ESC a).
        assert_ne!(
            windows("a", Some("ą"), CTRL_ALT),
            Route::Bytes(vec![0x1b, 0x01])
        );
        // Option-as-Meta set to Both on Windows doesn't turn AltGr into Meta either.
        assert_eq!(
            route("q", Some("@"), CTRL_ALT, false, true, true),
            Route::Text
        );
    }

    /// Where the layout has no character for Ctrl+Alt+key (US), it stays the xterm chord: ESC + the control byte
    /// ("meta sends escape"). Named keys keep their encodings; control codes in `key_char` are not text.
    #[test]
    fn windows_ctrl_alt_without_a_character_stays_a_chord() {
        assert_eq!(windows("q", None, CTRL_ALT), Route::Bytes(vec![0x1b, 0x11]));
        assert_eq!(windows("r", None, CTRL_ALT), Route::Bytes(vec![0x1b, 0x12]));
        assert_eq!(windows("7", None, CTRL_ALT), Route::Bytes(vec![0x1b, 0x1f]));
        assert_eq!(
            windows("q", Some("\u{11}"), CTRL_ALT),
            Route::Bytes(vec![0x1b, 0x11]),
            "a C0 code is no character"
        );
        assert_eq!(
            windows("q", Some("\u{85}"), CTRL_ALT),
            Route::Bytes(vec![0x1b, 0x11]),
            "nor is a C1 code"
        );
        assert_eq!(
            windows("q", Some(""), CTRL_ALT),
            Route::Bytes(vec![0x1b, 0x11])
        );
        assert_eq!(
            windows("space", Some(" "), CTRL_ALT),
            Route::Bytes(vec![0x00])
        );
        assert_eq!(
            windows("backspace", None, CTRL_ALT),
            Route::Bytes(vec![0x08])
        );
        assert_eq!(
            windows("up", None, CTRL_ALT),
            Route::Bytes(b"\x1b[1;7A".to_vec())
        );
        // Ctrl alone and Alt alone are unchanged: Ctrl+Q is ^Q, Alt+Q is the input system's (Option-as-Meta off).
        let ctrl = Mods { ctrl: true, ..NONE };
        let alt = Mods { alt: true, ..NONE };
        assert_eq!(windows("q", None, ctrl), Route::Bytes(vec![0x11]));
        assert_eq!(windows("q", Some("q"), alt), Route::Text);
        // Ctrl+Shift+C (the Windows/Linux copy chord) has no Alt: the AltGr rule never takes it. The view's clipboard
        // check runs first (`clip_chord`), so it copies; the encoder alone would give ^C.
        let ctrl_shift = Mods {
            ctrl: true,
            shift: true,
            alt: false,
        };
        assert!(!is_altgr_text("c", None, ctrl_shift, true));
        assert_eq!(windows("c", None, ctrl_shift), Route::Bytes(vec![0x03]));
    }

    /// macOS and Linux keep their behaviour: Linux AltGr arrives as a level-3 shift without Ctrl/Alt (plain text),
    /// macOS Option composes (or is Meta), and a Ctrl+Alt chord there is ESC + the control byte even with a character.
    #[test]
    fn ctrl_alt_is_a_chord_off_windows() {
        let off_windows = |key, ch, m, meta| route(key, ch, m, false, meta, false);
        assert_eq!(off_windows("q", Some("@"), NONE, false), Route::Text);
        assert_eq!(
            off_windows("q", Some("@"), CTRL_ALT, false),
            Route::Bytes(vec![0x1b, 0x11])
        );
        assert!(!is_altgr_text("q", Some("@"), CTRL_ALT, false));
        let alt = Mods { alt: true, ..NONE };
        assert_eq!(off_windows("q", Some("œ"), alt, false), Route::Text);
        assert_eq!(
            off_windows("b", Some("∫"), alt, true),
            Route::Bytes(b"\x1bb".to_vec())
        );
    }
}
