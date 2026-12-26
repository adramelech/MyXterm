//! A pane's screen as tmux describes it, turned into bytes that draw it in a terminal (TERM-113).

/// The most a terminal is told of one answer.
pub const MAX_PART: usize = 8 * 1024 * 1024;

/// What the first answer of [`crate::command::capture`] says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub history: u32,
    pub cols: u16,
    pub rows: u16,
    x: u16,
    y: u16,
    top: u16,
    bottom: u16,
    pub alternate: bool,
    /// Cursor, insert, cursor keys, keypad, origin, wrap, then the mouse (1000, 1002, 1003, 1005, 1006), then
    /// bracketed paste.
    flags: [bool; 12],
    saved: (u16, u16),
}

impl State {
    pub fn read(line: &[u8]) -> Option<State> {
        let text = std::str::from_utf8(line).ok()?;
        let n: Vec<u32> = (text.split_whitespace())
            .map(|w| w.parse().ok())
            .collect::<Option<_>>()?;
        if n.len() != 22 {
            return None;
        }
        // Coordinates end at the pane's edge.
        let side = |i: usize| {
            u16::try_from(n[i])
                .ok()
                .filter(|v| (1..=10_000).contains(v))
                .map(|v| v.min(crate::layout::MAX_CELLS))
        };
        let (cols, rows) = (side(1)?, side(2)?);
        let x = |i: usize| n[i].min(u32::from(cols) - 1) as u16;
        let y = |i: usize| n[i].min(u32::from(rows) - 1) as u16;
        let mut flags = [false; 12];
        for (f, v) in flags.iter_mut().zip(&n[8..20]) {
            *f = *v != 0;
        }
        Some(State {
            history: n[0],
            cols,
            rows,
            x: x(3),
            y: y(4),
            top: y(5),
            bottom: y(6),
            alternate: n[7] != 0,
            flags,
            saved: (x(20), y(21)),
        })
    }

    /// Everything after the rows: region, modes, the cursor's place.
    fn end(&self, out: &mut Vec<u8>) {
        let mut put = |s: &str| out.extend_from_slice(s.as_bytes());
        put(&format!("\x1b[{};{}r", self.top + 1, self.bottom + 1));
        let mode = |n: &str, on: bool| format!("\x1b[{n}{}", if on { 'h' } else { 'l' });
        let f = &self.flags;
        for (n, on) in [
            ("4", f[1]),
            ("?1", f[2]),
            ("?7", f[5]),
            ("?1000", f[6]),
            ("?1002", f[7]),
            ("?1003", f[8]),
            ("?1005", f[9]),
            ("?1006", f[10]),
            ("?6", f[4]),
            ("?25", f[0]),
        ] {
            // Modes of the mouse exclude each other in some terminals: the one that is on must come last.
            if on || !n.starts_with("?100") {
                put(&mode(n, on));
            }
        }
        // Older versions don't say it; a program's own setting stays then.
        if f[11] {
            put("\x1b[?2004h");
        }
        put(if f[3] { "\x1b=" } else { "\x1b>" });
        let y = if f[4] {
            self.y.saturating_sub(self.top)
        } else {
            self.y
        };
        put(&format!("\x1b[{};{}H", y + 1, self.x + 1));
    }
}

/// Whether a full-screen program puts the normal screen back in `output`.
pub fn leaves_alternate(output: &[u8]) -> bool {
    memchr::memmem::find_iter(output, b"\x1b[?").any(|i| {
        let rest = &output[i + 3..];
        [&b"1049l"[..], b"1047l", b"47l"]
            .iter()
            .any(|m| rest.starts_with(m))
    })
}

/// `lines` with the text of escape sequences left out.
fn plain(row: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(row.len());
    let mut i = 0;
    while i < row.len() {
        match row[i] {
            0x1b if row.get(i + 1) == Some(&b'[') => {
                i += 2;
                while i < row.len() && !(0x40..0x7f).contains(&row[i]) {
                    i += 1;
                }
            }
            0x1b if row.get(i + 1) == Some(&b']') => {
                while i < row.len() && row[i] != 0x07 {
                    if row[i] == 0x1b && row.get(i + 1) == Some(&b'\\') {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            0x1b => i += 1,
            b if b < 0x20 => {}
            b => v.push(b),
        }
        i += 1;
    }
    v
}

/// The rows of an answer: its last line end ends the last row.
fn rows(answer: &[u8]) -> impl Iterator<Item = &[u8]> {
    let a = answer.strip_suffix(b"\n").unwrap_or(answer);
    a.split(|b| *b == b'\n')
        .map(|r| r.strip_suffix(b"\r").unwrap_or(r))
}

/// For every row whether the next one goes on with it, from the same screen as `lines` (rows joined, plain).
fn joined(screen: &[&[u8]], lines: &[u8]) -> Vec<bool> {
    let mut v = vec![false; screen.len()];
    let mut at = 0;
    for line in rows(lines) {
        let mut rest = line;
        while let Some(row) = screen.get(at) {
            let row = plain(row);
            at += 1;
            match rest.strip_prefix(&row[..]) {
                // Some versions keep the spaces at the end only here.
                Some(r) if !r.trim_ascii_end().is_empty() && !row.is_empty() => {
                    v[at - 1] = at < screen.len();
                    rest = r;
                }
                _ => break,
            }
        }
    }
    v
}

fn draw(state: &State, screen: &[u8], lines: &[u8], out: &mut Vec<u8>) {
    let screen: Vec<&[u8]> = rows(screen).take(usize::from(state.rows)).collect();
    let joined = joined(&screen, lines);
    for (i, row) in screen.iter().enumerate() {
        if i == 0 || !joined[i - 1] {
            out.extend_from_slice(format!("\x1b[{};1H", i + 1).as_bytes());
        }
        out.extend_from_slice(row);
    }
}

/// No attributes, no region, no origin, wrapping on; line drawing in G1, as tmux writes it.
const PLAIN: &[u8] = b"\x1b[0m\x1b[?6l\x1b[?7h\x1b[4l\x1b[r\x1b)0\x0f";
/// Puts the usual characters back.
const DONE: &[u8] = b"\x0f\x1b[0m";

/// Draws a pane from nothing: scrollback, the screen, everything a program had set. `saved`: the normal screen behind a
/// full-screen program.
pub fn full(state: &State, screen: &[u8], lines: &[u8], history: &[u8], saved: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(history.len() + screen.len() + saved.len() + 4096);
    out.extend_from_slice(b"\x1bc");
    out.extend_from_slice(PLAIN);
    if state.history > 0 {
        for line in rows(history) {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        // Up out of the screen, so all of it is scrollback.
        out.extend_from_slice(format!("\x1b[{}H", state.rows).as_bytes());
        let up = (state.history).min(u32::from(state.rows) - 1);
        out.extend(std::iter::repeat_n(b'\n', up as usize));
    }
    if state.alternate {
        out.extend_from_slice(b"\x1b[0m");
        draw(state, saved, b"", &mut out);
        out.extend_from_slice(DONE);
        let (x, y) = state.saved;
        out.extend_from_slice(format!("\x1b[{};{}H\x1b[?1049h\x1b)0", y + 1, x + 1).as_bytes());
    }
    out.extend_from_slice(b"\x1b[0m");
    draw(state, screen, lines, &mut out);
    out.extend_from_slice(DONE);
    state.end(&mut out);
    out
}

/// Draws only the screen again, over what is there: after another size, when tmux has laid its lines out anew. In one
/// step (synchronized update), and with the program's colours kept for what it prints next.
pub fn screen(state: &State, screen: &[u8], lines: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(screen.len() + 4096);
    out.extend_from_slice(b"\x1b[?2026h\x1b7");
    out.extend_from_slice(PLAIN);
    // From the top left down: erasing the whole screen would put it into the scrollback once more.
    out.extend_from_slice(b"\x1b[H\x1b[J");
    draw(state, screen, lines, &mut out);
    out.extend_from_slice(b"\x0f\x1b8");
    state.end(&mut out);
    out.extend_from_slice(b"\x1b[?2026l");
    out
}

/// Draws the screen after output was left out: other than in [`screen`], nothing the terminal remembers of the program's
/// settings counts any more, not even which of the two screens is on.
pub fn missed(state: &State, screen: &[u8], lines: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(screen.len() + 4096);
    out.extend_from_slice(b"\x1b[?2026h\x1b[?1049");
    out.push(if state.alternate { b'h' } else { b'l' });
    out.extend_from_slice(b"\x1b[?1000;1002;1003;1005;1006l");
    out.extend_from_slice(PLAIN);
    out.extend_from_slice(b"\x1b[H\x1b[J");
    draw(state, screen, lines, &mut out);
    out.extend_from_slice(DONE);
    state.end(&mut out);
    out.extend_from_slice(b"\x1b[?2026l");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "7 10 4 3 2 0 3 0 1 0 1 0 0 1 0 0 1 0 1 1 0 0\n";

    #[test]
    fn a_state_is_read_and_kept_inside_the_pane() {
        let s = State::read(LINE.as_bytes()).unwrap();
        assert_eq!((s.history, s.cols, s.rows, s.x, s.y), (7, 10, 4, 3, 2));
        let far = LINE.replace("10 4 3 2 0 3", "10 4 900 900 900 900");
        let s = State::read(far.as_bytes()).unwrap();
        assert_eq!((s.x, s.y, s.top, s.bottom), (9, 3, 3, 3));
        let huge = State::read(LINE.replace("10 4", "10000 10000").as_bytes()).unwrap();
        assert_eq!((huge.cols, huge.rows), (1000, 1000));
        for bad in [
            "",
            "1 2 3",
            &LINE.replace("10 4", "10001 4"),
            &LINE.replace("10 4", "0 4"),
            &LINE.replace('7', "-7"),
            "\u{ff}",
        ] {
            assert_eq!(State::read(bad.as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn rows_of_one_line_are_drawn_as_one() {
        let s = State::read(LINE.as_bytes()).unwrap();
        let rows = b"\x1b[31mabcdefghij\r\nkl\x1b[39m        \r\n\r\nend       \r\n";
        let lines = b"abcdefghijkl        \r\n\r\nend       \r\n";
        let got = String::from_utf8(screen(&s, rows, lines)).unwrap();
        assert!(
            got.contains(
                "\x1b[1;1H\x1b[31mabcdefghijkl\x1b[39m        \x1b[3;1H\x1b[4;1Hend       \x0f"
            ),
            "{got:?}"
        );
        let spaces = b"abcdefghij\nkl\n\nend";
        let padded = b"abcdefghijkl   \n    \nend    \n";
        assert_eq!(
            joined(&spaces.split(|b| *b == b'\n').collect::<Vec<_>>(), padded),
            [true, false, false, false]
        );
        // Lines that don't fit the rows: every row at its place.
        let got = String::from_utf8(screen(&s, rows, b"other")).unwrap();
        assert!(got.contains("\x1b[2;1Hkl"));
        assert!(got.ends_with("\x1b[3;4H\x1b[?2026l"));
        assert!(got.contains("\x1b[?1003h") && !got.contains("\x1b[?1000"));
    }

    /// What was left out may have started or ended a full-screen program.
    #[test]
    fn after_missed_output_the_right_screen_is_on() {
        let s = State::read(LINE.as_bytes()).unwrap();
        let on = LINE.replace("2 0 3 0", "2 0 3 1");
        let on = State::read(on.as_bytes()).unwrap();
        assert!(on.alternate && !s.alternate);
        let text = |s: &State| String::from_utf8(missed(s, b"hey\n", b"hey\n")).unwrap();
        assert!(text(&s).contains("\x1b[?1049l") && text(&on).contains("\x1b[?1049h"));
        // The mouse of a program that is gone is off; this one's comes after.
        let t = text(&s);
        assert!(t.find("1006l").unwrap() < t.find("\x1b[?1003h").unwrap());
    }

    #[test]
    fn the_end_of_a_full_screen_program_is_seen() {
        assert!(leaves_alternate(b"x\x1b[?25h\x1b[?1049l\x1b[0m"));
        assert!(!leaves_alternate(b"\x1b[?1049h\x1b[?1l\x1b["));
    }

    #[test]
    fn odd_answers_draw_something_and_never_panic() {
        let s = State::read(LINE.as_bytes()).unwrap();
        for odd in [
            &b""[..],
            b"\x1b",
            b"\x1b[",
            b"\x1b]8;;",
            b"\n\n\n\n\n\n\n\n",
            b"\xff\xfe",
        ] {
            full(&s, odd, odd, odd, odd);
            screen(&s, odd, odd);
            missed(&s, odd, odd);
        }
    }
}
