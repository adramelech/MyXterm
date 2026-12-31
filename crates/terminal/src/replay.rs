//! A terminal without a program (REC-001): the same grid and parser as a live session's, fed by a recording.
//!
//! Nothing in the recording can act: there is no child and no stream, so the terminal's replies to queries have nowhere
//! to go, clipboard writes (OSC 52) are off, and messages and long commands are not reported. The [`Session`] is for
//! drawing, scrolling and copying; [`ReplayScreen`] is the player's side.

use crate::{Listener, Notice, SCROLLBACK_LINES, Session, Size, feed, marks, stream};
use crate::{ReplySink, alert_slot, filter, notice::Pending};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::Color;
use std::io::Write;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

/// Lines of scrollback of a replay. Fewer than a session's: a recording may say it is 1000 columns wide.
const REPLAY_LINES: usize = SCROLLBACK_LINES / 5;

/// Draws a recording. For the player's thread.
pub struct ReplayScreen {
    term: Arc<FairMutex<Term<Listener>>>,
    feeder: feed::Feeder,
    links: Arc<crate::LinkTable>,
    listener: Listener,
}

fn config() -> Config {
    Config {
        osc52: Osc52::Disabled,
        ..crate::engine_config(REPLAY_LINES)
    }
}

fn cells(cols: u16, rows: u16) -> Size {
    Size {
        cols,
        rows,
        cell_width: 1,
        cell_height: 1,
    }
}

impl Session {
    /// A terminal that shows what its [`ReplayScreen`] is given. Everything written to it is dropped.
    pub fn replay(notify: impl Fn(Notice) + Send + Sync + 'static) -> (Session, ReplayScreen) {
        let size = cells(80, 24);
        let notify: crate::Notify = Arc::new(notify);
        let listener = Listener {
            // Never set: a reply has no way out.
            sender: Arc::new(OnceLock::<ReplySink>::new()),
            pending: Arc::new(Pending::default()),
            output: Arc::new(AtomicBool::new(false)),
            exit: Arc::new(Mutex::new(None)),
            input_lock: Arc::new(AtomicBool::new(true)),
            gate: Arc::new(filter::WireGate::default()),
            quiet: Default::default(),
            alerts: alert_slot(&notify),
            notify,
            pictures: Default::default(),
        };
        let term = Arc::new(FairMutex::new(Term::new(config(), &size, listener.clone())));
        let links = Arc::new(crate::LinkTable::new());
        let session = Session {
            term: term.clone(),
            io: crate::Io::Stream(stream::Handle::nowhere(size)),
            size: crate::grid::SizeCell::new(size),
            pending: listener.pending.clone(),
            find: Mutex::new(None),
            output_since_find: listener.output.clone(),
            cwd: crate::CwdSlot::new(),
            exit: listener.exit.clone(),
            tee: None,
            input_lock: listener.input_lock.clone(),
            child_pid: None,
            token: crate::Token::NotRead,
            account: None,
            filter: None,
            charset: None,
            unsent: Mutex::new(None),
            device_keys: Default::default(),
            asked: Default::default(),
            gate: listener.gate.clone(),
            feeder: None,
            links: None,
            times: None,
            alerts: listener.alerts.clone(),
            pictures: listener.pictures.clone(),
            hover: Mutex::new(None),
            long: Default::default(),
            watch: AtomicBool::new(true),
        };
        let screen = ReplayScreen {
            term,
            feeder: feed::Feeder::new(links.clone()),
            links,
            listener,
        };
        (session, screen)
    }
}

impl ReplayScreen {
    /// A new terminal: no text, colours or modes of the earlier one.
    pub fn reset(&mut self, cols: u16, rows: u16) {
        self.feeder = feed::Feeder::new(self.links.clone());
        *self.term.lock() = Term::new(config(), &cells(cols, rows), self.listener.clone());
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let mut t = self.term.lock();
        t.resize(cells(cols, rows));
        feed::drop_blank_history(&mut t);
    }

    pub fn output(&mut self, bytes: &[u8]) {
        self.feeder.feed(&mut *self.term.lock(), bytes);
    }

    /// What was drawn may be shown, also what an unfinished synchronized update holds back.
    pub fn show(&mut self) {
        self.feeder.flush_sync(&mut *self.term.lock(), true);
        use alacritty_terminal::event::{Event, EventListener};
        self.listener.send_event(Event::Wakeup);
    }
}

/// The screen of a live session as output that draws it: where a recording begins.
#[derive(Clone)]
pub struct ScreenSource(pub(crate) Arc<FairMutex<Term<Listener>>>);

impl ScreenSource {
    /// Only for the session's own I/O thread, from its output sink: it is in the middle of a read there and must not
    /// queue for the terminal again. What is drawn is everything before the chunk the sink was called with.
    pub fn draw(&self) -> Vec<u8> {
        screen(&self.0.lock_unfair())
    }
}

/// A reset, then the visible rows with their styles, the cursor and the current style. No scrollback.
fn screen<T>(t: &Term<T>) -> Vec<u8> {
    let mut out = b"\x1bc".to_vec();
    if t.mode().contains(TermMode::ALT_SCREEN) {
        out.extend_from_slice(b"\x1b[?1049h");
    }
    let plain = style(&Cell::default());
    let mut now = plain.clone();
    for row in 0..t.screen_lines() {
        let line = &t.grid()[Line(row as i32)];
        let blank = |c: &Cell| (c.c == ' ' || c.c == '\0') && style(c) == plain;
        let Some(last) = (0..t.columns()).rfind(|c| !blank(&line[Column(*c)])) else {
            continue;
        };
        let _ = write!(out, "\x1b[{};1H", row + 1);
        for col in 0..=last {
            let cell = &line[Column(col)];
            if (cell.flags).intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            put_style(&mut now, cell, &mut out);
            let c = if cell.c == '\0' { ' ' } else { cell.c };
            let more = cell.zerowidth().unwrap_or_default().iter().copied();
            for c in std::iter::once(c).chain(more.filter(|z| !marks::is_sentinel(*z))) {
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }
    let cursor = &t.grid().cursor;
    let (row, col) = (cursor.point.line.0 + 1, cursor.point.column.0 + 1);
    let _ = write!(out, "\x1b[{row};{col}H");
    put_style(&mut now, &cursor.template, &mut out);
    if !t.mode().contains(TermMode::SHOW_CURSOR) {
        out.extend_from_slice(b"\x1b[?25l");
    }
    out
}

fn put_style(now: &mut String, cell: &Cell, out: &mut Vec<u8>) {
    let s = style(cell);
    if *now != s {
        out.extend_from_slice(s.as_bytes());
        *now = s;
    }
}

/// The cell's style as one SGR sequence that sets all of it.
fn style(cell: &Cell) -> String {
    let mut s = String::from("\x1b[0");
    let flags = [
        (Flags::BOLD, 1),
        (Flags::DIM, 2),
        (Flags::ITALIC, 3),
        (Flags::ALL_UNDERLINES, 4),
        (Flags::INVERSE, 7),
        (Flags::HIDDEN, 8),
        (Flags::STRIKEOUT, 9),
    ];
    for (f, n) in flags {
        if cell.flags.intersects(f) {
            s.push_str(&format!(";{n}"));
        }
    }
    for (c, ground) in [(cell.fg, 30), (cell.bg, 40)] {
        match c {
            Color::Named(n) => match n as usize {
                n @ 0..=7 => s.push_str(&format!(";{}", ground + n)),
                n @ 8..=15 => s.push_str(&format!(";{}", ground + 60 + n - 8)),
                // The terminal's own colours.
                _ => {}
            },
            Color::Indexed(n) => s.push_str(&format!(";{};5;{n}", ground + 8)),
            Color::Spec(c) => {
                s.push_str(&format!(";{};2;{};{};{}", ground + 8, c.r, c.g, c.b));
            }
        }
    }
    s.push('m');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Palette;

    fn play(pieces: &[&[u8]]) -> (Session, ReplayScreen, Arc<Mutex<Vec<Notice>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let (session, mut screen) = Session::replay(move |n| s2.lock().expect("seen").push(n));
        screen.reset(40, 6);
        for p in pieces {
            screen.output(p);
        }
        screen.show();
        (session, screen, seen)
    }

    fn rows(s: &Session) -> Vec<String> {
        let snap = s.snapshot(&Palette::default());
        let lines = snap.lines.iter().map(|l| l.text.trim_end().to_string());
        lines.collect()
    }

    #[test]
    fn a_recording_asks_and_sets_nothing() {
        // Cursor position, device attributes, a clipboard write, a message, a colour query, focus reports.
        let ask = b"a\x1b[6n\x1b[c\x1b]52;c;c2VjcmV0\x07\x1b]9;hello\x07\x1b]777;notify;a;b\x07\x1b]10;?\x07\x1b[?1004hb";
        let (s, _screen, seen) = play(&[ask]);
        assert_eq!(rows(&s)[0], "ab");
        assert!(s.take_clipboard_request().is_none());
        assert!(s.input_dropped() && !s.offer(b"x".to_vec()));
        let seen = seen.lock().expect("seen").clone();
        assert!(seen.iter().all(|n| *n == Notice::Damage), "{seen:?}");
    }

    #[test]
    fn a_reset_leaves_nothing_of_what_was_there() {
        let (s, mut screen, _) = play(&[b"\x1b[31m\x1b[?1049h\x1b[?25lold\x1b]0;half"]);
        screen.reset(30, 5);
        screen.output(b"new");
        screen.show();
        let snap = s.snapshot(&Palette::default());
        assert_eq!((snap.cols, snap.rows, snap.alt_screen), (30, 5, false));
        assert_eq!(rows(&s)[0], "new");
        assert!(snap.cursor.is_some_and(|c| c.visible && c.col == 3));
        screen.resize(20, 3);
        let snap = s.snapshot(&Palette::default());
        assert_eq!((snap.cols, snap.rows), (20, 3));
    }

    #[test]
    fn an_unfinished_synchronized_update_is_shown() {
        let (s, _screen, _) = play(&[b"\x1b[?2026hhidden"]);
        assert_eq!(rows(&s)[0], "hidden");
    }

    /// The first event of a recording: drawn into an empty terminal it gives the same screen.
    #[test]
    fn a_drawn_screen_is_the_same_screen() {
        let mut text = Vec::new();
        text.extend_from_slice(b"\x1b[?1049h\x1b[1;31mred\x1b[0m \x1b[7mrev\x1b[0m \x1b[38;5;208mix\x1b[48;2;1;2;3mrgb");
        text.extend_from_slice("\r\n\r\n\x1b[0m\u{4e2d}e\u{301}\x1b[94;4mbright".as_bytes());
        text.extend_from_slice(
            b"\x1b[0m\x1b[6;1H0123456789012345678901234567890123456789\x1b[3;5H\x1b[32m",
        );
        let (a, screen, _) = play(&[&text]);
        let drawn = ScreenSource(screen.term.clone()).draw();
        // Into a terminal that shows something else.
        let (b, mut other, _) = play(&[b"rubbish\x1b[41m\x1b[3;4r", &drawn]);
        let p = Palette::default();
        assert_eq!(a.snapshot(&p).lines, b.snapshot(&p).lines);
        assert_eq!(a.snapshot(&p).cursor, b.snapshot(&p).cursor);
        assert!(b.snapshot(&p).alt_screen);
        // The style goes on.
        let mut screen = screen;
        screen.output(b"x");
        other.output(b"x");
        assert_eq!(a.snapshot(&p).lines, b.snapshot(&p).lines);
    }
}
