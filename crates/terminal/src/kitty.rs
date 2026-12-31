//! The kitty keyboard protocol (TERM-115): a program that asks for it gets keys that xterm's encoding can't tell apart,
//! Ctrl+I from Tab, Shift+Enter from Enter, Esc without a pause. fish, Neovim, Helix and many newer programs ask.
//! Here are what programs asked for ([`Keyboard`], [`Watched`]) and how a key looks then ([`Asked`]).
//! <https://sw.kovidgoyal.net/kitty/keyboard-protocol/>
//!
//! `alacritty_terminal` has the protocol too, but its own list of requests must stay off (`Config::kitty_keyboard`): we
//! keep a short one, and only where MyXterm feeds the parser itself. Without that (a local shell on Windows, a
//! recording) the requests are ignored and no question is answered, which tells a program that there is no such protocol.
//!
//! The rest of MyXterm goes on with the xterm bytes of a key: the command history, several terminals at once, "is this
//! Enter". Only the write to a session turns them into what its program asked for ([`crate::Session::write_typed`]).

use crate::keys::Mods;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::cursor_icon::CursorIcon;
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
    KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, PrivateMode, Rgb,
    ScpCharPath, ScpUpdateMode, StandardCharset, TabulationClearMode,
};
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyEvent {
    #[default]
    Press,
    Repeat,
    Release,
}

/// One key as the window system told it (GPUI's names, as in [`crate::keys::to_bytes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub key: String,
    /// The text it types, if any.
    pub text: Option<String>,
    pub mods: Mods,
    pub event: KeyEvent,
}

/// Where bytes that go to a session come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    Key(Key),
    /// Text the system's input method committed: letters, dead keys, IME, dictation.
    Text,
}

impl Typed {
    pub fn is_release(&self) -> bool {
        matches!(self, Typed::Key(k) if k.event == KeyEvent::Release)
    }
}

/// What the program asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Asked {
    /// Keys that were ambiguous come as escape codes.
    disambiguate: bool,
    /// Repeats and releases are told, too.
    events: bool,
    /// The shifted character beside the key's own.
    alternates: bool,
    /// Every key comes as an escape code, letters included.
    all: bool,
    /// And with it the text it types.
    text: bool,
}

impl Asked {
    fn of(m: KeyboardModes) -> Asked {
        Asked {
            disambiguate: m.contains(KeyboardModes::DISAMBIGUATE_ESC_CODES),
            events: m.contains(KeyboardModes::REPORT_EVENT_TYPES),
            alternates: m.contains(KeyboardModes::REPORT_ALTERNATE_KEYS),
            all: m.contains(KeyboardModes::REPORT_ALL_KEYS_AS_ESC),
            text: m.contains(KeyboardModes::REPORT_ASSOCIATED_TEXT),
        }
    }

    pub fn wants_releases(self) -> bool {
        self.events
    }

    /// The bytes for `typed`, whose xterm bytes are `legacy`; `None`: those (for a release: nothing).
    pub fn encode(self, typed: &Typed, legacy: &[u8]) -> Option<Vec<u8>> {
        match typed {
            Typed::Key(k) => self.key(k),
            Typed::Text if self.all => std::str::from_utf8(legacy).ok().map(|t| self.typed_text(t)),
            Typed::Text => None,
        }
    }

    fn key(self, k: &Key) -> Option<Vec<u8>> {
        let escapes = self.disambiguate || self.all;
        let event = match k.event {
            KeyEvent::Press => 1,
            KeyEvent::Repeat if self.events => 2,
            KeyEvent::Repeat => 1,
            KeyEvent::Release if self.events => 3,
            KeyEvent::Release => return None,
        };
        let mods = k.mods.param();
        let plain = mods == 1 && event == 1;
        // `CSI number ; modifiers : event final`, as short as it goes.
        let csi = |number: &str, last: char| {
            let mut s = format!("\x1b[{number}");
            if !plain {
                let _ = write!(s, "{};{mods}", if number.is_empty() { "1" } else { "" });
                if event > 1 {
                    let _ = write!(s, ":{event}");
                }
            }
            s.push(last);
            Some(s.into_bytes())
        };
        let named = |number: &str, last: char| {
            // Without the first request only what xterm has no word for (a repeat, a release) looks new.
            if escapes || event > 1 {
                csi(number, last)
            } else {
                None
            }
        };
        match k.key.as_str() {
            // These three stay as they were, so that "reset" can be typed after a program that forgot to say goodbye.
            "enter" | "tab" | "backspace" if !self.all && (mods == 1 || event == 3) => None,
            "enter" if escapes => csi("13", 'u'),
            "tab" if escapes => csi("9", 'u'),
            "backspace" if escapes => csi("127", 'u'),
            "enter" | "tab" | "backspace" => None,
            "escape" => named("27", 'u'),
            "up" => named("", 'A'),
            "down" => named("", 'B'),
            "right" => named("", 'C'),
            "left" => named("", 'D'),
            "home" => named("", 'H'),
            "end" => named("", 'F'),
            "insert" => named("2", '~'),
            "delete" => named("3", '~'),
            "pageup" => named("5", '~'),
            "pagedown" => named("6", '~'),
            "f1" => named("", 'P'),
            "f2" => named("", 'Q'),
            // `CSI R` is an answer to "where is the cursor".
            "f3" => named("13", '~'),
            "f4" => named("", 'S'),
            "f5" => named("15", '~'),
            "f6" => named("17", '~'),
            "f7" => named("18", '~'),
            "f8" => named("19", '~'),
            "f9" => named("20", '~'),
            "f10" => named("21", '~'),
            "f11" => named("23", '~'),
            "f12" => named("24", '~'),
            key => {
                let c = match key {
                    "space" => ' ',
                    _ => {
                        let mut chars = key.chars();
                        let c = chars.next()?;
                        if chars.next().is_some() {
                            return None;
                        }
                        lower(c)
                    }
                };
                // A letter is text, which the input method sends; only its end is told here.
                if event < 3 && !k.mods.ctrl && !k.mods.alt {
                    return None;
                }
                if event == 1 && !escapes {
                    return None;
                }
                let mut number = u32::from(c).to_string();
                if self.alternates && k.mods.shift {
                    let typed = k.text.as_deref().and_then(one).unwrap_or_else(|| upper(c));
                    if typed != c && !typed.is_control() {
                        let _ = write!(number, ":{}", u32::from(typed));
                    }
                }
                csi(&number, 'u')
            }
        }
    }

    /// Letters for a program that wants every key as an escape code. An input method doesn't say which keys it took,
    /// so each character counts as its own key.
    fn typed_text(self, text: &str) -> Vec<u8> {
        let mut out = String::new();
        for c in text.chars() {
            let c = if c == '\n' { '\r' } else { c };
            let key = lower(c);
            let _ = write!(out, "\x1b[{}", u32::from(key));
            if key != c {
                if self.alternates {
                    let _ = write!(out, ":{}", u32::from(c));
                }
                out.push_str(";2");
            }
            if self.text && !c.is_control() {
                let _ = write!(out, "{};{}", if key == c { ";" } else { "" }, u32::from(c));
            }
            out.push('u');
        }
        out.into_bytes()
    }
}

/// What the program in front asked for: written by the I/O thread, read with every key.
#[derive(Default)]
pub(crate) struct Slot(AtomicU8);

impl Slot {
    pub(crate) fn asked(&self) -> Asked {
        Asked::of(KeyboardModes::from_bits_truncate(
            self.0.load(Ordering::Relaxed),
        ))
    }
}

/// Requests kept below the present one. Programs nest two or three deep; the oldest goes when it gets silly.
const DEEP: usize = 16;

/// One screen's requests.
#[derive(Default)]
struct Requests {
    now: u8,
    below: Vec<u8>,
}

impl Requests {
    fn push(&mut self, bits: u8) {
        if self.below.len() == DEEP {
            self.below.remove(0);
        }
        self.below.push(self.now);
        self.now = bits;
    }

    fn pop(&mut self, n: u16) {
        for _ in 0..usize::from(n).min(DEEP + 1) {
            self.now = self.below.pop().unwrap_or(0);
        }
    }
}

type Reply = Arc<dyn Fn(String) + Send + Sync>;

/// The requests of a terminal's programs: the normal and the alternate screen have their own.
#[derive(Default)]
pub(crate) struct Keyboard {
    screens: [Requests; 2],
    /// `None`: no such protocol here.
    offered: Option<(Arc<Slot>, Reply)>,
}

impl Keyboard {
    pub(crate) fn offer(&mut self, slot: Arc<Slot>, reply: Reply) {
        self.offered = Some((slot, reply));
    }

    /// `term` as the parser's handler, with the keyboard requests taken out.
    pub(crate) fn watch<'a, T: EventListener>(
        &'a mut self,
        term: &'a mut Term<T>,
    ) -> Watched<'a, T> {
        Watched { term, keys: self }
    }
}

/// Zero-width characters kept on one cell, our own row marks and times (about 20 at most) among them.
const MOST_MARKS: usize = crate::marks::SCAN;

/// The engine as the parser sees it: with our keyboard requests, and with a limit it doesn't have itself.
pub(crate) struct Watched<'a, T: EventListener> {
    term: &'a mut Term<T>,
    keys: &'a mut Keyboard,
}

impl<T: EventListener> Watched<'_, T> {
    fn screen(&mut self) -> &mut Requests {
        &mut self.keys.screens[usize::from(self.term.mode().contains(TermMode::ALT_SCREEN))]
    }

    /// Whether the cell that the next combining mark goes to has as many as we keep. The engine chooses the same cell.
    #[cold]
    fn cell_is_full(&self) -> bool {
        let grid = self.term.grid();
        let at = grid.cursor.point;
        let row = &grid[at.line];
        let mut col = at.column;
        if !grid.cursor.input_needs_wrap {
            col.0 = col.0.saturating_sub(1);
        }
        if row[col].flags.contains(Flags::WIDE_CHAR_SPACER) {
            col.0 = col.0.saturating_sub(1);
        }
        (row[col].zerowidth()).is_some_and(|z| z.len() >= MOST_MARKS)
    }

    fn tell(&mut self) {
        let now = self.screen().now;
        if let Some((slot, _)) = &self.keys.offered {
            slot.0.store(now, Ordering::Relaxed);
        }
    }
}

macro_rules! to_the_term {
    ($($name:ident($($arg:ident: $of:ty),*);)*) => {$(
        #[inline]
        fn $name(&mut self, $($arg: $of),*) {
            Handler::$name(&mut *self.term, $($arg),*)
        }
    )*};
}

impl<T: EventListener> Handler for Watched<'_, T> {
    fn report_keyboard_mode(&mut self) {
        let now = self.screen().now;
        if let Some((_, reply)) = &self.keys.offered {
            reply(format!("\x1b[?{now}u"));
        }
    }

    fn push_keyboard_mode(&mut self, mode: KeyboardModes) {
        self.screen().push(mode.bits());
        self.tell();
    }

    fn pop_keyboard_modes(&mut self, n: u16) {
        self.screen().pop(n);
        self.tell();
    }

    fn set_keyboard_mode(&mut self, mode: KeyboardModes, how: KeyboardModesApplyBehavior) {
        let now = &mut self.screen().now;
        *now = match how {
            KeyboardModesApplyBehavior::Replace => mode.bits(),
            KeyboardModesApplyBehavior::Union => *now | mode.bits(),
            KeyboardModesApplyBehavior::Difference => *now & !mode.bits(),
        };
        self.tell();
    }

    /// `reset` in a shell brings the usual keys back after a program that crashed.
    fn reset_state(&mut self) {
        Handler::reset_state(&mut *self.term);
        self.keys.screens = Default::default();
        self.tell();
    }

    // These two change the screen.
    fn set_private_mode(&mut self, mode: PrivateMode) {
        Handler::set_private_mode(&mut *self.term, mode);
        self.tell();
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        Handler::unset_private_mode(&mut *self.term, mode);
        self.tell();
    }

    /// The engine keeps every combining mark a program sends to a cell; here a cell has room for [`MOST_MARKS`]
    /// (REG-062). It looks at the cell itself, so moving the cursor away and back doesn't help.
    #[inline]
    fn input(&mut self, c: char) {
        if c >= '\u{a0}' && c.width() == Some(0) && self.cell_is_full() {
            return;
        }
        Handler::input(&mut *self.term, c);
    }

    /// `CSI 1 J` with the cursor on the second line: the engine leaves the first one as it is.
    fn clear_screen(&mut self, mode: ClearMode) {
        if matches!(mode, ClearMode::Above) && self.term.grid().cursor.point.line == Line(1) {
            self.term.grid_mut().reset_region(..Line(1));
        }
        Handler::clear_screen(&mut *self.term, mode);
    }

    // Everything else in vte 0.15's trait.
    to_the_term! {
        set_title(a: Option<String>);
        set_cursor_style(a: Option<CursorStyle>);
        set_cursor_shape(a: CursorShape);
        goto(a: i32, b: usize);
        goto_line(a: i32);
        goto_col(a: usize);
        insert_blank(a: usize);
        move_up(a: usize);
        move_down(a: usize);
        identify_terminal(a: Option<char>);
        device_status(a: usize);
        move_forward(a: usize);
        move_backward(a: usize);
        move_down_and_cr(a: usize);
        move_up_and_cr(a: usize);
        put_tab(a: u16);
        backspace();
        carriage_return();
        linefeed();
        bell();
        substitute();
        newline();
        set_horizontal_tabstop();
        scroll_up(a: usize);
        scroll_down(a: usize);
        insert_blank_lines(a: usize);
        delete_lines(a: usize);
        erase_chars(a: usize);
        delete_chars(a: usize);
        move_backward_tabs(a: u16);
        move_forward_tabs(a: u16);
        save_cursor_position();
        restore_cursor_position();
        clear_line(a: LineClearMode);
        clear_tabs(a: TabulationClearMode);
        set_tabs(a: u16);
        reverse_index();
        terminal_attribute(a: Attr);
        set_mode(a: Mode);
        unset_mode(a: Mode);
        report_mode(a: Mode);
        report_private_mode(a: PrivateMode);
        set_scrolling_region(a: usize, b: Option<usize>);
        set_keypad_application_mode();
        unset_keypad_application_mode();
        set_active_charset(a: CharsetIndex);
        configure_charset(a: CharsetIndex, b: StandardCharset);
        set_color(a: usize, b: Rgb);
        dynamic_color_sequence(a: String, b: usize, c: &str);
        reset_color(a: usize);
        clipboard_store(a: u8, b: &[u8]);
        clipboard_load(a: u8, b: &str);
        decaln();
        push_title();
        pop_title();
        text_area_size_pixels();
        text_area_size_chars();
        set_hyperlink(a: Option<Hyperlink>);
        set_mouse_cursor_icon(a: CursorIcon);
        set_modify_other_keys(a: ModifyOtherKeys);
        report_modify_other_keys();
        set_scp(a: ScpCharPath, b: ScpUpdateMode);
    }
}

fn one(s: &str) -> Option<char> {
    let mut chars = s.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn lower(c: char) -> char {
    let mut l = c.to_lowercase();
    l.next().filter(|_| l.next().is_none()).unwrap_or(c)
}

fn upper(c: char) -> char {
    let mut u = c.to_uppercase();
    u.next().filter(|_| u.next().is_none()).unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Column;

    /// A small terminal that was told `bytes`.
    fn fed(bytes: &[u8]) -> Term<VoidListener> {
        let size = crate::Size {
            cols: 10,
            rows: 4,
            cell_width: 8,
            cell_height: 16,
        };
        let mut t = Term::new(Default::default(), &size, VoidListener);
        crate::feed::Feeder::new(Default::default()).feed(&mut t, bytes);
        t
    }

    /// REG-062.
    #[test]
    fn a_cell_keeps_a_limited_number_of_combining_marks() {
        let marks = |t: &Term<VoidListener>, line, col| {
            (t.grid()[Line(line)][Column(col)].zerowidth()).map_or(0, <[char]>::len)
        };
        let many = "\u{0301}".repeat(5_000);
        let t = fed(format!("e{many}").as_bytes());
        assert_eq!(marks(&t, 0, 0), MOST_MARKS);
        // On a wide character, at the right edge, and in portions with the cursor moved in between.
        let t = fed(format!("\u{65e5}{many}").as_bytes());
        assert_eq!(marks(&t, 0, 0), MOST_MARKS);
        let t = fed(format!("0123456789{many}").as_bytes());
        assert_eq!(marks(&t, 0, 9), MOST_MARKS);
        let t = fed(format!("e{}", "\u{0301}\u{0301}\x1b[H\x1b[C".repeat(500)).as_bytes());
        assert_eq!(marks(&t, 0, 0), MOST_MARKS);
        // What people write stays whole, and the text after it too.
        let t = fed("e\u{0301}\u{0323}x".as_bytes());
        assert_eq!(marks(&t, 0, 0), 2);
        assert_eq!(t.grid()[Line(0)][Column(1)].c, 'x');
    }

    #[test]
    fn erase_above_takes_the_first_line_too() {
        let first = |t: &Term<VoidListener>, line| -> String {
            (0..4).map(|c| t.grid()[Line(line)][Column(c)].c).collect()
        };
        let t = fed(b"abcd\r\nefgh\r\nijkl\x1b[2;2H\x1b[1J");
        assert_eq!(first(&t, 0), "    ");
        assert_eq!(first(&t, 1), "  gh");
        assert_eq!(first(&t, 2), "ijkl");
        // On the first line it stays with that line.
        let t = fed(b"abcd\r\nefgh\x1b[1;2H\x1b[1J");
        assert_eq!((first(&t, 0), first(&t, 1)), ("  cd".into(), "efgh".into()));
    }

    /// The engine's own list of requests stays off, also when a new version of it has other defaults.
    #[test]
    fn only_our_own_list_is_in_use() {
        assert!(!alacritty_terminal::term::Config::default().kitty_keyboard);
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // In two parts, so that this line isn't found.
        let on = concat!("kitty_keyboard", ": true");
        for f in std::fs::read_dir(src).expect("src").flatten() {
            if f.path().extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(f.path()).expect("read");
                assert!(!text.contains(on), "{:?}", f.path());
            }
        }
    }

    use KeyEvent::{Press, Release, Repeat};

    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
    };
    const CTRL: Mods = Mods { ctrl: true, ..NONE };
    const SHIFT: Mods = Mods {
        shift: true,
        ..NONE
    };

    fn asked(bits: u8) -> Asked {
        Asked {
            disambiguate: bits & 1 != 0,
            events: bits & 2 != 0,
            alternates: bits & 4 != 0,
            all: bits & 8 != 0,
            text: bits & 16 != 0,
        }
    }

    fn sent(bits: u8, key: &str, mods: Mods, event: KeyEvent) -> Option<String> {
        let key = Typed::Key(Key {
            key: key.into(),
            text: None,
            mods,
            event,
        });
        let bytes = asked(bits).encode(&key, b"legacy")?;
        Some(
            String::from_utf8(bytes)
                .expect("ASCII")
                .replace('\x1b', "^["),
        )
    }

    #[test]
    fn nothing_changes_for_a_program_that_did_not_ask() {
        for key in ["escape", "enter", "up", "i", "f3", "delete"] {
            for mods in [NONE, CTRL, SHIFT] {
                for event in [Press, Repeat, Release] {
                    assert_eq!(sent(0, key, mods, event), None, "{key}");
                }
            }
        }
        assert_eq!(asked(0).encode(&Typed::Text, b"a"), None);
        assert_eq!(
            asked(7).encode(&Typed::Text, b"a"),
            None,
            "letters stay letters"
        );
    }

    /// The table of the protocol's "disambiguate escape codes", which most programs ask for alone.
    #[test]
    fn keys_that_were_the_same_differ() {
        for (key, mods, want) in [
            ("escape", NONE, Some("^[[27u")),
            ("i", CTRL, Some("^[[105;5u")),
            (
                "I",
                Mods {
                    shift: true,
                    ..CTRL
                },
                Some("^[[105;6u"),
            ),
            ("a", Mods { alt: true, ..NONE }, Some("^[[97;3u")),
            ("space", CTRL, Some("^[[32;5u")),
            ("Ж", CTRL, Some("^[[1078;5u")),
            // Typed after a program that crashed, "reset" and Enter still work.
            ("enter", NONE, None),
            ("tab", NONE, None),
            ("backspace", NONE, None),
            ("enter", SHIFT, Some("^[[13;2u")),
            ("tab", SHIFT, Some("^[[9;2u")),
            ("backspace", CTRL, Some("^[[127;5u")),
            ("up", NONE, Some("^[[A")),
            ("up", CTRL, Some("^[[1;5A")),
            ("f1", NONE, Some("^[[P")),
            ("f3", NONE, Some("^[[13~")),
            ("f3", SHIFT, Some("^[[13;2~")),
            ("delete", NONE, Some("^[[3~")),
            ("pageup", CTRL, Some("^[[5;5~")),
            ("shift", SHIFT, None),
        ] {
            assert_eq!(sent(1, key, mods, Press).as_deref(), want, "{key} {mods:?}");
            assert_eq!(sent(1, key, mods, Repeat).as_deref(), want, "{key} held");
            assert_eq!(sent(1, key, mods, Release), None, "{key} let go");
        }
    }

    #[test]
    fn repeats_and_releases_only_where_asked() {
        for (bits, key, mods, event, want) in [
            (3, "up", NONE, Repeat, Some("^[[1;1:2A")),
            (3, "up", NONE, Release, Some("^[[1;1:3A")),
            (3, "a", NONE, Press, None),
            (3, "a", NONE, Repeat, None),
            (3, "a", NONE, Release, Some("^[[97;1:3u")),
            (3, "c", CTRL, Release, Some("^[[99;5:3u")),
            (3, "enter", NONE, Release, None),
            (3, "enter", CTRL, Release, None),
            (11, "enter", NONE, Release, Some("^[[13;1:3u")),
            (2, "escape", NONE, Press, None),
            (2, "escape", NONE, Release, Some("^[[27;1:3u")),
            (2, "delete", NONE, Repeat, Some("^[[3;1:2~")),
            (2, "c", CTRL, Press, None),
        ] {
            assert_eq!(
                sent(bits, key, mods, event).as_deref(),
                want,
                "{bits} {key} {event:?}"
            );
        }
    }

    #[test]
    fn every_key_as_a_code_and_its_text() {
        let text = |bits: u8, t: &str| {
            let bytes = asked(bits)
                .encode(&Typed::Text, t.as_bytes())
                .expect("codes");
            String::from_utf8(bytes)
                .expect("ASCII")
                .replace('\x1b', "^[")
        };
        assert_eq!(text(8, "aB"), "^[[97u^[[98;2u");
        assert_eq!(text(12, "B"), "^[[98:66;2u");
        assert_eq!(text(24, "aB漢"), "^[[97;;97u^[[98;2;66u^[[28450;;28450u");
        assert_eq!(text(24, "\n"), "^[[13u");
        assert_eq!(sent(8, "enter", NONE, Press).as_deref(), Some("^[[13u"));
        assert_eq!(sent(8, "tab", NONE, Press).as_deref(), Some("^[[9u"));
        // The shifted character comes from the layout if it is known.
        let shifted = Typed::Key(Key {
            key: "2".into(),
            text: Some("\"".into()),
            mods: Mods {
                shift: true,
                ..CTRL
            },
            event: Press,
        });
        assert_eq!(
            asked(5).encode(&shifted, b"").as_deref(),
            Some(&b"\x1b[50:34;6u"[..])
        );
    }

    /// Every method of vte's trait is handed on or handled: a missing one would do nothing, silently.
    #[test]
    fn the_parser_does_the_same_through_it() {
        use crate::Size;
        use alacritty_terminal::term::Config;
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
        let size = Size {
            cols: 30,
            rows: 8,
            cell_width: 8,
            cell_height: 16,
        };
        let input = b"\x1b]2;title\x07abc\tdef\r\nx\x08\x1b[31;1mred\x1b[0m\x1b[2;5Hq\x1b[3G\x1b[4d\x1b[2@\x1b[A\x1b[2B\
            \x1b[C\x1b[D\x1b[E\x1b[F\x1b[2X\x1b[P\x1b[L\x1b[M\x1b7\x1b[S\x1b[T\x1b8\x1b[K\x1bH\x1b[Z\x1b[I\x1bM\x1b[2;6r\
            \x1b[4hins\x1b[4l\x1b(0qqq\x1b(B\x1b=\x1b[?1049halt\x1b[?1049l\x1b[5 q\x1b]8;;http://a.example\x07l\x1b]8;;\x07\
            \x1b[1J\x1b[3g\x1b[?5W\x1b]4;1;#102030\x07\x1b[J\x1bEend\x1a";
        let run = |watched: bool| {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor<StdSyncHandler> = Processor::new();
            let mut k = Keyboard::default();
            if watched {
                p.advance(&mut k.watch(&mut t), input);
            } else {
                p.advance(&mut t, input);
            }
            let cells: Vec<_> = t.grid().display_iter().map(|c| c.cell.clone()).collect();
            (cells, t.grid().cursor.point, *t.mode(), t.colors()[1])
        };
        assert!(run(true) == run(false));
        let of = |s: &str, all: &str| all.matches(s).count();
        let me = include_str!("kitty.rs");
        let list = &me[me.find("to_the_term! {").expect("list")..me.find("fn one(").expect("end")];
        assert_eq!(of(");\n", list), METHODS - 9);
    }

    /// The methods of vte 0.15's `Handler`; nine are handled here.
    const METHODS: usize = 71;

    #[test]
    fn requests_nest_on_each_screen_and_stay_few() {
        use crate::Size;
        use alacritty_terminal::term::Config;
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
        let size = Size {
            cols: 20,
            rows: 4,
            cell_width: 8,
            cell_height: 16,
        };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        let mut k = Keyboard::default();
        let slot = Arc::new(Slot::default());
        let said = Arc::new(std::sync::Mutex::new(String::new()));
        let to = said.clone();
        k.offer(
            slot.clone(),
            Arc::new(move |s| to.lock().expect("said").push_str(&s)),
        );
        let mut feed = |bytes: &str| {
            p.advance(&mut k.watch(&mut t), bytes.as_bytes());
            slot.0.load(Ordering::Relaxed)
        };
        assert_eq!(feed("\x1b[>1u"), 1);
        assert_eq!(feed("\x1b[>3u\x1b[?u"), 3);
        // The editor's own screen starts without, and leaves the shell's alone.
        assert_eq!(feed("\x1b[?1049h"), 0);
        assert_eq!(feed("\x1b[>31u"), 31);
        assert_eq!(feed("\x1b[=8;3u"), 23);
        assert_eq!(feed("\x1b[=8;2u"), 31);
        assert_eq!(feed("\x1b[?1049l\x1b[?u"), 3);
        assert_eq!(feed("\x1b[<u"), 1);
        assert_eq!(feed("\x1b[<9u\x1b[?u"), 0);
        assert_eq!(*said.lock().expect("said"), "\x1b[?3u\x1b[?3u\x1b[?0u");
        // As many as somebody likes to send.
        assert_eq!(feed(&"\x1b[>5u".repeat(20_000)), 5);
        assert_eq!(feed("\x1b[<15u"), 5);
        assert_eq!(feed("\x1b[>7u\x1bc"), 0, "reset");
        assert_eq!(feed("\x1b[<3u"), 0);
        assert!(k.screens.iter().all(|s| s.below.len() <= DEEP));
    }
}
