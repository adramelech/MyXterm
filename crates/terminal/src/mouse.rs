//! xterm mouse reporting (TERM-102 acceptance 3, issue #220): which mouse events a program asked for, and the bytes
//! that report one.
//!
//! The engine (`alacritty_terminal` 0.26 with `vte` 0.15) tracks these DEC private modes:
//! 1000 (press and release), 1002 (also motion while a button is held), 1003 (also motion with no button),
//! 1005 (UTF-8 coordinates), 1006 (SGR reports) and 1007 (alternate scroll). It does not parse 9 (X10 press-only)
//! or 1015 (urxvt decimal reports): a program that asks only for those gets no reports, and this module does not
//! pretend otherwise. Practically every program that uses the mouse (mc, htop, vim, tmux, less) asks for 1000/1002
//! with 1006.
//!
//! [`encode`] writes one report into a fixed stack buffer: no allocation per event.

use alacritty_terminal::term::TermMode;

/// Which mouse events the program asked for. The engine clears the other two when one of 1000/1002/1003 is set, so
/// the last one set wins, as in xterm. Unlike xterm, resetting a mode that is not the current one (`?1000l` while
/// 1002 is on) leaves tracking on: the engine only clears the bit named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tracking {
    /// No reports: the mouse is the terminal's own (selection, scrollback).
    #[default]
    Off,
    /// 1000: presses and releases (and the wheel).
    Click,
    /// 1002: as `Click`, plus motion while a button is held.
    Drag,
    /// 1003: as `Drag`, plus motion with no button held.
    Motion,
}

/// How a report is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    /// `CSI M Cb Cx Cy`, each byte 32 + value; coordinates up to 223.
    #[default]
    Default,
    /// 1005: as `Default`, but a coordinate from 96 on is a two-byte UTF-8 sequence; up to 2015.
    Utf8,
    /// 1006: `CSI < b ; x ; y M` (press, motion) or `m` (release), decimal; no coordinate limit.
    Sgr,
}

impl Encoding {
    /// The highest 1-based coordinate this encoding can carry (`None`: no limit).
    pub fn limit(self) -> Option<u16> {
        match self {
            Encoding::Default => Some(DEFAULT_LIMIT as u16),
            Encoding::Utf8 => Some(UTF8_LIMIT as u16),
            Encoding::Sgr => None,
        }
    }
}

/// The mouse-related modes of a terminal, read under one lock ([`crate::Session::mouse_mode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseMode {
    pub tracking: Tracking,
    pub encoding: Encoding,
    /// 1007: on the alternate screen with no tracking, the wheel sends cursor keys (on by default, as in xterm).
    pub alternate_scroll: bool,
    pub alt_screen: bool,
    /// DECCKM: cursor keys are `SS3 A` rather than `CSI A`.
    pub app_cursor: bool,
    /// Lines the view is scrolled back from the live bottom (0 = live).
    pub display_offset: usize,
}

impl MouseMode {
    pub(crate) fn from_term(mode: TermMode, display_offset: usize) -> MouseMode {
        let tracking = if mode.contains(TermMode::MOUSE_MOTION) {
            Tracking::Motion
        } else if mode.contains(TermMode::MOUSE_DRAG) {
            Tracking::Drag
        } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            Tracking::Click
        } else {
            Tracking::Off
        };
        let encoding = if mode.contains(TermMode::SGR_MOUSE) {
            Encoding::Sgr
        } else if mode.contains(TermMode::UTF8_MOUSE) {
            Encoding::Utf8
        } else {
            Encoding::Default
        };
        MouseMode {
            tracking,
            encoding,
            alternate_scroll: mode.contains(TermMode::ALTERNATE_SCROLL),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            display_offset,
        }
    }

    /// Whether the program asked for mouse reports at all.
    pub fn reporting(&self) -> bool {
        self.tracking != Tracking::Off
    }

    /// Whether the wheel becomes cursor keys (alternate screen, 1007 on, no tracking).
    pub fn wheel_as_arrows(&self) -> bool {
        !self.reporting() && self.alt_screen && self.alternate_scroll
    }
}

/// A mouse button as reported to the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// The wheel away from the user (scroll up). Wheel "buttons" have no release.
    WheelUp,
    WheelDown,
}

impl Button {
    fn code(self) -> u8 {
        match self {
            Button::Left => 0,
            Button::Middle => 1,
            Button::Right => 2,
            Button::WheelUp => 64,
            Button::WheelDown => 65,
        }
    }

    fn is_wheel(self) -> bool {
        matches!(self, Button::WheelUp | Button::WheelDown)
    }
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Press,
    Release,
    /// The pointer moved to another cell (with `button` held, or none).
    Motion,
}

/// Modifier keys held, as xterm reports them (Shift 4, Meta 8, Control 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub shift: bool,
    pub meta: bool,
    pub ctrl: bool,
}

impl Mods {
    fn bits(self) -> u8 {
        (u8::from(self.shift) << 2) | (u8::from(self.meta) << 3) | (u8::from(self.ctrl) << 4)
    }
}

/// One mouse event on the grid. `col` and `row` are 0-based viewport cells; reports are 1-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    pub action: Action,
    /// `None` only for motion with no button held.
    pub button: Option<Button>,
    pub mods: Mods,
    pub col: u16,
    pub row: u16,
}

impl Tracking {
    /// Whether a program with this tracking mode gets `ev` reported.
    pub fn wants(self, ev: &MouseEvent) -> bool {
        match (self, ev.action, ev.button) {
            (Tracking::Off, ..) => false,
            // The wheel has no release; nor does a release of no button mean anything.
            (_, Action::Release, Some(b)) => !b.is_wheel(),
            (_, Action::Release, None) => false,
            (_, Action::Press, b) => b.is_some(),
            (Tracking::Click, Action::Motion, _) => false,
            (Tracking::Drag, Action::Motion, b) => b.is_some_and(|b| !b.is_wheel()),
            (Tracking::Motion, Action::Motion, b) => b.is_none_or(|b| !b.is_wheel()),
        }
    }
}

/// The longest report: `ESC [ < 127 ; 65535 ; 65535 M` is 19 bytes.
const REPORT_CAP: usize = 24;

/// One encoded report, on the stack.
#[derive(Clone, Copy)]
pub struct Report {
    buf: [u8; REPORT_CAP],
    len: u8,
}

impl Report {
    fn new() -> Report {
        Report {
            buf: [0; REPORT_CAP],
            len: 0,
        }
    }

    fn push(&mut self, b: u8) {
        self.buf[usize::from(self.len)] = b;
        self.len += 1;
    }

    fn push_slice(&mut self, s: &[u8]) {
        for &b in s {
            self.push(b);
        }
    }

    fn push_dec(&mut self, mut v: u32) {
        let mut digits = [0u8; 10];
        let mut n = 0;
        loop {
            digits[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for i in (0..n).rev() {
            self.push(digits[i]);
        }
    }

    /// A 1-based coordinate in the `Default`/`Utf8` encodings: 32 + value as one raw byte, or under 1005 from 128
    /// on as a two-byte UTF-8 sequence. The caller has checked the limit.
    fn push_coord(&mut self, v: u32, utf8: bool) {
        let c = 32 + v;
        if c < 0x80 || !utf8 {
            self.push(c as u8);
        } else {
            self.push(0xC0 | (c >> 6) as u8);
            self.push(0x80 | (c & 0x3F) as u8);
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..usize::from(self.len)]
    }
}

impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Report({:?})",
            self.as_bytes().escape_ascii().to_string()
        )
    }
}

/// Highest 1-based coordinate the `Default` encoding can carry (32 + 223 = 255).
pub const DEFAULT_LIMIT: u32 = 223;
/// Highest 1-based coordinate the 1005 encoding can carry (32 + 2015 = 2047, the last two-byte UTF-8 value).
pub const UTF8_LIMIT: u32 = 2015;

/// The report for `ev`, or `None` when it has none: a wheel release, a release or press of no button, or a cell
/// past what the encoding can carry (`Default` beyond column/row 223, `Utf8` beyond 2015). Like alacritty, an
/// out-of-range event is dropped rather than clamped onto a wrong cell. Allocates nothing.
pub fn encode(ev: &MouseEvent, encoding: Encoding) -> Option<Report> {
    let (x, y) = (u32::from(ev.col) + 1, u32::from(ev.row) + 1);
    let code = match (ev.action, ev.button) {
        (Action::Release, Some(b)) if b.is_wheel() => return None,
        (Action::Press | Action::Release, None) => return None,
        // Legacy encodings can't say which button went up.
        (Action::Release, Some(_)) if encoding != Encoding::Sgr => 3,
        (Action::Press | Action::Release, Some(b)) => b.code(),
        (Action::Motion, Some(b)) => b.code() + 32,
        (Action::Motion, None) => 3 + 32,
    } + ev.mods.bits();
    let mut r = Report::new();
    match encoding {
        Encoding::Sgr => {
            r.push_slice(b"\x1b[<");
            r.push_dec(u32::from(code));
            r.push(b';');
            r.push_dec(x);
            r.push(b';');
            r.push_dec(y);
            r.push(if ev.action == Action::Release {
                b'm'
            } else {
                b'M'
            });
        }
        Encoding::Default | Encoding::Utf8 => {
            let limit = if encoding == Encoding::Utf8 {
                UTF8_LIMIT
            } else {
                DEFAULT_LIMIT
            };
            if x > limit || y > limit {
                return None;
            }
            r.push_slice(b"\x1b[M");
            r.push(32 + code);
            let utf8 = encoding == Encoding::Utf8;
            r.push_coord(x, utf8);
            r.push_coord(y, utf8);
        }
    }
    Some(r)
}

/// The cursor key the wheel sends on the alternate screen under 1007 (one per line scrolled).
pub fn alternate_scroll_key(up: bool, app_cursor: bool) -> &'static [u8] {
    match (up, app_cursor) {
        (true, true) => b"\x1bOA",
        (false, true) => b"\x1bOB",
        (true, false) => b"\x1b[A",
        (false, false) => b"\x1b[B",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(action: Action, button: Option<Button>, col: u16, row: u16) -> MouseEvent {
        MouseEvent {
            action,
            button,
            mods: Mods::default(),
            col,
            row,
        }
    }

    fn bytes(e: &MouseEvent, enc: Encoding) -> Option<Vec<u8>> {
        encode(e, enc).map(|r| r.as_bytes().to_vec())
    }

    #[test]
    fn sgr_reports_press_and_release_of_each_button() {
        let cases = [
            (Button::Left, "0"),
            (Button::Middle, "1"),
            (Button::Right, "2"),
        ];
        for (b, code) in cases {
            let press = bytes(&ev(Action::Press, Some(b), 4, 9), Encoding::Sgr).unwrap();
            assert_eq!(press, format!("\x1b[<{code};5;10M").into_bytes(), "{b:?}");
            // SGR keeps the button on release and ends with a lowercase m.
            let rel = bytes(&ev(Action::Release, Some(b), 4, 9), Encoding::Sgr).unwrap();
            assert_eq!(rel, format!("\x1b[<{code};5;10m").into_bytes(), "{b:?}");
        }
    }

    #[test]
    fn default_encoding_reports_release_as_button_3() {
        let press = bytes(
            &ev(Action::Press, Some(Button::Right), 0, 0),
            Encoding::Default,
        );
        assert_eq!(press.unwrap(), b"\x1b[M\x22\x21\x21");
        for b in [Button::Left, Button::Middle, Button::Right] {
            let rel = bytes(&ev(Action::Release, Some(b), 0, 0), Encoding::Default).unwrap();
            assert_eq!(rel, b"\x1b[M\x23\x21\x21", "{b:?}");
            let rel = bytes(&ev(Action::Release, Some(b), 0, 0), Encoding::Utf8).unwrap();
            assert_eq!(rel, b"\x1b[M\x23\x21\x21", "{b:?}");
        }
    }

    #[test]
    fn wheel_is_64_and_65_and_has_no_release() {
        let up = ev(Action::Press, Some(Button::WheelUp), 2, 3);
        let down = ev(Action::Press, Some(Button::WheelDown), 2, 3);
        assert_eq!(bytes(&up, Encoding::Sgr).unwrap(), b"\x1b[<64;3;4M");
        assert_eq!(bytes(&down, Encoding::Sgr).unwrap(), b"\x1b[<65;3;4M");
        assert_eq!(
            bytes(&up, Encoding::Default).unwrap(),
            b"\x1b[M\x60\x23\x24"
        );
        assert_eq!(
            bytes(&down, Encoding::Default).unwrap(),
            b"\x1b[M\x61\x23\x24"
        );
        for enc in [Encoding::Default, Encoding::Utf8, Encoding::Sgr] {
            let rel = ev(Action::Release, Some(Button::WheelUp), 2, 3);
            assert_eq!(bytes(&rel, enc), None, "{enc:?}");
        }
    }

    #[test]
    fn modifiers_add_shift_4_meta_8_ctrl_16() {
        let mut e = ev(Action::Press, Some(Button::Left), 0, 0);
        let cases = [
            (
                Mods {
                    shift: true,
                    ..Mods::default()
                },
                4,
            ),
            (
                Mods {
                    meta: true,
                    ..Mods::default()
                },
                8,
            ),
            (
                Mods {
                    ctrl: true,
                    ..Mods::default()
                },
                16,
            ),
            (
                Mods {
                    shift: true,
                    meta: true,
                    ctrl: true,
                },
                28,
            ),
        ];
        for (mods, add) in cases {
            e.mods = mods;
            assert_eq!(
                bytes(&e, Encoding::Sgr).unwrap(),
                format!("\x1b[<{add};1;1M").into_bytes()
            );
            assert_eq!(
                bytes(&e, Encoding::Default).unwrap(),
                [0x1b, b'[', b'M', 32 + add, 33, 33]
            );
        }
        // On a wheel event too (ctrl+wheel up = 64 + 16).
        let mut w = ev(Action::Press, Some(Button::WheelUp), 0, 0);
        w.mods.ctrl = true;
        assert_eq!(bytes(&w, Encoding::Sgr).unwrap(), b"\x1b[<80;1;1M");
    }

    #[test]
    fn motion_adds_32_and_no_button_is_35() {
        let drag = ev(Action::Motion, Some(Button::Left), 9, 0);
        assert_eq!(bytes(&drag, Encoding::Sgr).unwrap(), b"\x1b[<32;10;1M");
        assert_eq!(
            bytes(&drag, Encoding::Default).unwrap(),
            b"\x1b[M\x40\x2a\x21"
        );
        let right = ev(Action::Motion, Some(Button::Right), 9, 0);
        assert_eq!(bytes(&right, Encoding::Sgr).unwrap(), b"\x1b[<34;10;1M");
        let hover = ev(Action::Motion, None, 9, 0);
        assert_eq!(bytes(&hover, Encoding::Sgr).unwrap(), b"\x1b[<35;10;1M");
        assert_eq!(
            bytes(&hover, Encoding::Default).unwrap(),
            b"\x1b[M\x43\x2a\x21"
        );
    }

    #[test]
    fn default_encoding_drops_cells_past_223() {
        let e = |col, row| ev(Action::Press, Some(Button::Left), col, row);
        // Column 223 (1-based) is the last: byte 255.
        assert_eq!(
            bytes(&e(222, 0), Encoding::Default).unwrap(),
            b"\x1b[M\x20\xff\x21"
        );
        assert_eq!(bytes(&e(223, 0), Encoding::Default), None);
        assert_eq!(bytes(&e(0, 223), Encoding::Default), None);
        // SGR has no such limit.
        assert_eq!(
            bytes(&e(299, 499), Encoding::Sgr).unwrap(),
            b"\x1b[<0;300;500M"
        );
        assert_eq!(
            bytes(&e(u16::MAX - 1, u16::MAX - 1), Encoding::Sgr).unwrap(),
            b"\x1b[<0;65535;65535M"
        );
    }

    #[test]
    fn limits_match_what_the_encodings_carry() {
        for enc in [Encoding::Default, Encoding::Utf8] {
            let last = enc.limit().expect("limit") - 1;
            let e = ev(Action::Release, Some(Button::Left), last, last);
            assert!(encode(&e, enc).is_some(), "{enc:?}");
            let e = ev(Action::Release, Some(Button::Left), last + 1, 0);
            assert!(encode(&e, enc).is_none(), "{enc:?}");
        }
        assert_eq!(Encoding::Sgr.limit(), None);
    }

    #[test]
    fn utf8_encoding_uses_two_bytes_from_column_96() {
        let e = |col| ev(Action::Press, Some(Button::Left), col, 0);
        // 1-based 95 → 127, one byte; 96 → 128 = U+0080 = C2 80.
        assert_eq!(
            bytes(&e(94), Encoding::Utf8).unwrap(),
            b"\x1b[M\x20\x7f\x21"
        );
        assert_eq!(
            bytes(&e(95), Encoding::Utf8).unwrap(),
            b"\x1b[M\x20\xc2\x80\x21"
        );
        // 300 → 332 = U+014C = C5 8C; the default encoding can't carry it.
        assert_eq!(
            bytes(&e(299), Encoding::Utf8).unwrap(),
            b"\x1b[M\x20\xc5\x8c\x21"
        );
        assert_eq!(bytes(&e(299), Encoding::Default), None);
        // 2015 → 2047 = U+07FF = DF BF is the last; 2016 is dropped.
        assert_eq!(
            bytes(&e(2014), Encoding::Utf8).unwrap(),
            b"\x1b[M\x20\xdf\xbf\x21"
        );
        assert_eq!(bytes(&e(2015), Encoding::Utf8), None);
        assert!(std::str::from_utf8(&bytes(&e(1000), Encoding::Utf8).unwrap()).is_ok());
    }

    #[test]
    fn each_tracking_mode_wants_its_events() {
        let press = ev(Action::Press, Some(Button::Left), 0, 0);
        let release = ev(Action::Release, Some(Button::Left), 0, 0);
        let wheel = ev(Action::Press, Some(Button::WheelDown), 0, 0);
        let drag = ev(Action::Motion, Some(Button::Left), 1, 0);
        let hover = ev(Action::Motion, None, 1, 0);
        let table = [
            (Tracking::Off, [false, false, false, false, false]),
            (Tracking::Click, [true, true, true, false, false]),
            (Tracking::Drag, [true, true, true, true, false]),
            (Tracking::Motion, [true, true, true, true, true]),
        ];
        for (t, want) in table {
            let got = [press, release, wheel, drag, hover].map(|e| t.wants(&e));
            assert_eq!(got, want, "{t:?}");
        }
        let wheel_up = ev(Action::Release, Some(Button::WheelUp), 0, 0);
        assert!(!Tracking::Motion.wants(&wheel_up));
    }

    #[test]
    fn modes_come_from_the_engine() {
        let m = |mode: TermMode| MouseMode::from_term(mode, 0);
        assert_eq!(m(TermMode::empty()).tracking, Tracking::Off);
        assert_eq!(m(TermMode::MOUSE_REPORT_CLICK).tracking, Tracking::Click);
        assert_eq!(m(TermMode::MOUSE_DRAG).tracking, Tracking::Drag);
        assert_eq!(m(TermMode::MOUSE_MOTION).tracking, Tracking::Motion);
        assert_eq!(
            m(TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE).encoding,
            Encoding::Sgr
        );
        assert_eq!(m(TermMode::UTF8_MOUSE).encoding, Encoding::Utf8);
        assert_eq!(m(TermMode::empty()).encoding, Encoding::Default);
        // 1007 is on by default; arrows only on the alternate screen and only without tracking.
        let alt = TermMode::default() | TermMode::ALT_SCREEN;
        assert!(m(alt).wheel_as_arrows());
        assert!(!m(TermMode::default()).wheel_as_arrows());
        assert!(!m(alt | TermMode::MOUSE_REPORT_CLICK).wheel_as_arrows());
        assert!(!m(TermMode::ALT_SCREEN).wheel_as_arrows());
    }

    /// The modes as the real engine parses them from what mc, htop, vim and tmux send.
    #[test]
    fn the_engine_sets_the_modes_programs_ask_for() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::term::{Config, Term};
        struct Dims;
        impl Dimensions for Dims {
            fn total_lines(&self) -> usize {
                24
            }
            fn screen_lines(&self) -> usize {
                24
            }
            fn columns(&self) -> usize {
                80
            }
        }
        let after = |bytes: &[u8]| {
            let mut t = Term::new(Config::default(), &Dims, VoidListener);
            let mut p: alacritty_terminal::vte::ansi::Processor = Default::default();
            p.advance(&mut t, bytes);
            MouseMode::from_term(*t.mode(), 0)
        };
        assert_eq!(after(b"").tracking, Tracking::Off);
        // mc (ncurses, xterm-256color): 1000 + 1002 + 1006; the last tracking mode set wins.
        let mc = after(b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        assert_eq!((mc.tracking, mc.encoding), (Tracking::Drag, Encoding::Sgr));
        assert!(mc.alt_screen);
        // tmux "mouse on" with any-motion; htop: 1000 + 1006.
        let tmux = after(b"\x1b[?1003h\x1b[?1006h");
        assert_eq!(
            (tmux.tracking, tmux.encoding),
            (Tracking::Motion, Encoding::Sgr)
        );
        let htop = after(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            (htop.tracking, htop.encoding),
            (Tracking::Click, Encoding::Sgr)
        );
        assert_eq!(after(b"\x1b[?1000h\x1b[?1005h").encoding, Encoding::Utf8);
        assert_eq!(after(b"\x1b[?1000h").encoding, Encoding::Default);
        // Turning tracking off ends reports; 1006 off falls back to the default encoding.
        assert_eq!(after(b"\x1b[?1002h\x1b[?1002l").tracking, Tracking::Off);
        assert_eq!(
            after(b"\x1b[?1000h\x1b[?1006h\x1b[?1006l").encoding,
            Encoding::Default
        );
        // Not parsed by the engine (see the module docs): no reports, never a guessed protocol.
        assert_eq!(after(b"\x1b[?9h").tracking, Tracking::Off);
        assert_eq!(after(b"\x1b[?1000h\x1b[?1015h").encoding, Encoding::Default);
        // 1007 off: the wheel no longer becomes arrows on the alternate screen.
        assert!(after(b"\x1b[?1049h").wheel_as_arrows());
        assert!(!after(b"\x1b[?1049h\x1b[?1007l").wheel_as_arrows());
        assert!(after(b"\x1b[?1h").app_cursor);
    }

    #[test]
    fn alternate_scroll_keys_follow_decckm() {
        assert_eq!(alternate_scroll_key(true, false), b"\x1b[A");
        assert_eq!(alternate_scroll_key(false, false), b"\x1b[B");
        assert_eq!(alternate_scroll_key(true, true), b"\x1bOA");
        assert_eq!(alternate_scroll_key(false, true), b"\x1bOB");
    }
}
