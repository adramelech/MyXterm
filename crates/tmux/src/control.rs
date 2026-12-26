//! tmux's control mode (`tmux -CC`, TERM-113): the bytes a host sends, read into events.
//!
//! Everything in it is the host's: every line is bounded, numbers are read as numbers, and a program's output goes on
//! as it is found, in place, without a copy or an allocation of its own ([`Parser::feed`]).
//!
//! A reply stands between `%begin` and `%end` lines with the same three numbers. A program's text that a reply quotes
//! (a captured screen) can hold such a line. With tmux's command number and the second it runs in, both of which can be
//! guessed, it ends the reply early, and what comes after it reads like tmux's own words. The parser can't tell: who
//! asks for a pane's text must ask for a proof behind it ([`crate::command::capture`]) and believe nothing before that.
//! Here only the order of the numbers is checked.

/// Starts control mode on a terminal.
const OPENING: &[u8] = b"\x1bP1000p";
/// Longest line that isn't output.
const MAX_LINE: usize = 64 * 1024;
/// Longest beginning of a line that says what the line is.
const MAX_HEAD: usize = 96;

/// What a tmux says by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note<'a> {
    /// A window came, went or has another name: ask for the windows again.
    Windows,
    WindowClosed(u32),
    Layout {
        window: u32,
        /// All panes.
        all: &'a str,
        /// Those that are shown: one, while it is zoomed.
        shown: &'a str,
    },
    /// The session has another name, or this connection shows another one now.
    Session,
    /// Output of this pane was left out because we were too slow.
    Paused(u32),
    /// The pane went into or out of tmux's copy mode.
    Mode(u32),
    /// tmux ends the connection, with its reason (may be empty).
    Exit(&'a str),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// What the program in `pane` printed.
    Output {
        pane: u32,
        bytes: &'a [u8],
    },
    /// A part of the reply to a command.
    Reply(&'a [u8]),
    /// The reply is complete. `ours`: to a command of this connection.
    Done {
        ours: bool,
        ok: bool,
    },
    Note(Note<'a>),
    /// This isn't what tmux sends: end the connection.
    Broken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Collecting the beginning of a line into `line`.
    Head,
    /// In the text of an output line.
    Output(u32),
    /// In a line of a reply.
    Body,
    /// In a line of no interest, or too long.
    Skip,
}

/// See the module.
pub struct Parser {
    state: State,
    line: Vec<u8>,
    /// The numbers after `%begin` of the open reply.
    guard: Option<Vec<u8>>,
    /// The number of the last reply: they only grow.
    number: Option<u64>,
    /// An escape that the last chunk ended in: digits so far and their value.
    escape: Option<(u8, u32)>,
    ended: bool,
}

impl Default for Parser {
    fn default() -> Self {
        Parser {
            state: State::Head,
            line: Vec::with_capacity(256),
            guard: None,
            number: None,
            escape: None,
            ended: false,
        }
    }
}

fn number(b: &[u8]) -> Option<u32> {
    (!b.is_empty() && b.len() <= 10)
        .then(|| std::str::from_utf8(b).ok()?.parse().ok())
        .flatten()
}

/// `%5`, `@5`.
fn id(word: &str, mark: char) -> Option<u32> {
    number(word.strip_prefix(mark)?.as_bytes())
}

/// `%output %5 ` and `%extended-output %5 12 : `: the pane, once the whole beginning is there.
fn output_of(line: &[u8]) -> Option<u32> {
    if let Some(r) = line.strip_prefix(b"%output %") {
        return number(r.strip_suffix(b" ")?);
    }
    let r = line.strip_prefix(b"%extended-output %")?;
    let r = r.strip_suffix(b" : ")?;
    number(&r[..r.iter().position(|b| *b == b' ')?])
}

/// The next line break or backslash. Control characters come escaped: a bare CR is part of the line end that the host's
/// terminal layer made.
fn stop(b: &[u8]) -> Option<usize> {
    memchr::memchr3(b'\\', b'\n', b'\r', b)
}

impl Parser {
    /// Reads `buf` and tells `sink` what is in it, in order. Output is un-escaped inside `buf`.
    pub fn feed(&mut self, buf: &mut [u8], sink: &mut impl FnMut(Event)) {
        let mut at = 0;
        while at < buf.len() && !self.ended {
            at = match self.state {
                State::Head => self.head(buf, at, sink),
                State::Output(pane) => self.output(pane, buf, at, sink),
                State::Body => {
                    let end = memchr::memchr(b'\n', &buf[at..]).map(|i| at + i + 1);
                    let to = end.unwrap_or(buf.len());
                    sink(Event::Reply(&buf[at..to]));
                    if end.is_some() {
                        self.state = State::Head;
                    }
                    to
                }
                State::Skip => match memchr::memchr(b'\n', &buf[at..]) {
                    Some(i) => {
                        self.state = State::Head;
                        at + i + 1
                    }
                    None => buf.len(),
                },
            };
        }
    }

    fn head(&mut self, buf: &[u8], mut at: usize, sink: &mut impl FnMut(Event)) -> usize {
        while at < buf.len() {
            let b = buf[at];
            // A line of a reply that isn't a mark goes on as it is.
            if self.line.is_empty() && self.guard.is_some() && b != b'%' {
                self.state = State::Body;
                return at;
            }
            at += 1;
            if b == b'\n' {
                if self.line.last() == Some(&b'\r') {
                    self.line.pop();
                }
                let line = std::mem::take(&mut self.line);
                self.whole(&line, sink);
                self.line = line;
                self.line.clear();
                return at;
            }
            self.line.push(b);
            if self.guard.is_some() {
                if self.line.len() > MAX_HEAD {
                    sink(Event::Reply(&self.line));
                    self.line.clear();
                    self.state = State::Body;
                    return at;
                }
            } else if b == b' ' && self.line.len() <= MAX_HEAD {
                if let Some(pane) = output_of(&self.line) {
                    self.line.clear();
                    self.state = State::Output(pane);
                    return at;
                }
            } else if self.line.len() > MAX_LINE {
                self.line.clear();
                self.state = State::Skip;
                return at;
            }
        }
        at
    }

    fn output(
        &mut self,
        pane: u32,
        buf: &mut [u8],
        from: usize,
        sink: &mut impl FnMut(Event),
    ) -> usize {
        let (mut read, mut write) = (from, from);
        let mut end = false;
        while read < buf.len() {
            if let Some((digits, value)) = self.escape {
                let b = buf[read];
                self.escape = None;
                if (b'0'..=b'7').contains(&b) {
                    read += 1;
                    let value = value * 8 + u32::from(b - b'0');
                    if digits == 2 {
                        buf[write] = value as u8;
                        write += 1;
                    } else {
                        self.escape = Some((digits + 1, value));
                    }
                }
                continue;
            }
            let run = stop(&buf[read..]).unwrap_or(buf.len() - read);
            if read != write {
                buf.copy_within(read..read + run, write);
            }
            read += run;
            write += run;
            match buf.get(read) {
                Some(b'\n') => {
                    read += 1;
                    end = true;
                    break;
                }
                Some(b'\r') => read += 1,
                Some(_) => {
                    read += 1;
                    self.escape = Some((0, 0));
                }
                None => {}
            }
        }
        if write > from {
            sink(Event::Output {
                pane,
                bytes: &buf[from..write],
            });
        }
        if end {
            self.escape = None;
            self.state = State::Head;
        }
        read
    }

    fn whole(&mut self, line: &[u8], sink: &mut impl FnMut(Event)) {
        let after = |mark: &[u8]| line.strip_prefix(mark);
        if let Some(open) = &self.guard {
            let ok = after(b"%end ") == Some(open);
            if ok || after(b"%error ") == Some(open) {
                let ours = open.ends_with(b" 1");
                self.guard = None;
                return sink(Event::Done { ours, ok });
            }
            sink(Event::Reply(line));
            return sink(Event::Reply(b"\n"));
        }
        if let Some(g) = after(b"%begin ") {
            let n = (g.split(|b| *b == b' ').nth(1))
                .and_then(|n| std::str::from_utf8(n).ok()?.parse::<u64>().ok());
            if n.is_none() || n <= self.number {
                self.ended = true;
                return sink(Event::Broken);
            }
            self.number = n;
            self.guard = Some(g.to_vec());
            return;
        }
        if after(b"%end ").or(after(b"%error ")).is_some() {
            self.ended = true;
            return sink(Event::Broken);
        }
        let Ok(text) = std::str::from_utf8(line) else {
            // A window's name in another encoding: the windows are asked for anyway.
            if line.starts_with(b"%window-renamed ") {
                sink(Event::Note(Note::Windows));
            }
            return;
        };
        let (word, rest) = text.split_once(' ').unwrap_or((text, ""));
        let mut args = rest.split(' ');
        let mut arg = || args.next().unwrap_or_default();
        let note = match word {
            "%window-add" | "%window-renamed" => Some(Note::Windows),
            "%session-changed" | "%session-renamed" => Some(Note::Session),
            "%window-close" | "%unlinked-window-close" => id(arg(), '@').map(Note::WindowClosed),
            "%layout-change" => id(arg(), '@').map(|window| {
                let all = arg();
                let shown = arg();
                Note::Layout {
                    window,
                    all,
                    shown: if shown.is_empty() { all } else { shown },
                }
            }),
            "%pause" => id(arg(), '%').map(Note::Paused),
            "%pane-mode-changed" => id(arg(), '%').map(Note::Mode),
            "%exit" => {
                self.ended = true;
                Some(Note::Exit(rest))
            }
            _ => None,
        };
        if let Some(n) = note {
            sink(Event::Note(n));
        }
    }
}

/// Waits for the start of control mode in what a terminal prints; everything before it is for the screen (the host's
/// greeting, "can't find session").
#[derive(Default)]
pub struct Opening {
    seen: usize,
}

impl Opening {
    /// Puts what `chunk` has for the screen into `screen`. `Some(n)`: control mode begins at `chunk[n]`.
    pub fn feed(&mut self, chunk: &[u8], screen: &mut Vec<u8>) -> Option<usize> {
        for (i, b) in chunk.iter().enumerate() {
            if *b != OPENING[self.seen] {
                screen.extend_from_slice(&OPENING[..self.seen]);
                self.seen = 0;
            }
            if *b == OPENING[self.seen] {
                self.seen += 1;
                if self.seen == OPENING.len() {
                    self.seen = 0;
                    return Some(i + 1);
                }
            } else {
                screen.push(*b);
            }
        }
        None
    }
}

/// Takes the window title that programs under `TERM=screen…` and `tmux…` set out of their output (`ESC k … ESC \`): only
/// tmux knows this sequence, a terminal would print the title.
#[derive(Default)]
pub struct TitleFilter {
    at: Title,
    len: usize,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Title {
    #[default]
    No,
    /// The chunk ended in ESC.
    Esc,
    In,
    /// An ESC inside a title.
    InEsc,
}

const MAX_TITLE: usize = 1024;

impl TitleFilter {
    /// Hands `bytes` without titles to `out`, in pieces.
    pub fn feed(&mut self, bytes: &[u8], out: &mut impl FnMut(&[u8])) {
        let mut rest = bytes;
        while !rest.is_empty() {
            match self.at {
                Title::No => match memchr::memmem::find(rest, b"\x1bk") {
                    Some(i) => {
                        if i > 0 {
                            out(&rest[..i]);
                        }
                        rest = &rest[i + 2..];
                        (self.at, self.len) = (Title::In, 0);
                    }
                    None => {
                        let cut = rest.len() - usize::from(rest.ends_with(b"\x1b"));
                        if cut > 0 {
                            out(&rest[..cut]);
                        }
                        if cut < rest.len() {
                            self.at = Title::Esc;
                        }
                        return;
                    }
                },
                Title::Esc => {
                    if rest[0] == b'k' {
                        rest = &rest[1..];
                        (self.at, self.len) = (Title::In, 0);
                    } else {
                        self.at = Title::No;
                        out(b"\x1b");
                    }
                }
                Title::In | Title::InEsc => {
                    let b = rest[0];
                    rest = &rest[1..];
                    self.len += 1;
                    self.at = match (self.at, b) {
                        (Title::InEsc, b'\\') | (_, b'\x07') => Title::No,
                        (_, b'\x1b') => Title::InEsc,
                        // Not a title after all: output goes on.
                        _ if self.len > MAX_TITLE => Title::No,
                        _ => Title::In,
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything `text` says, cut into chunks of `n` bytes, as lines.
    fn read(text: &[u8], n: usize) -> Vec<String> {
        let mut p = Parser::default();
        let mut got: Vec<String> = Vec::new();
        for c in text.chunks(n) {
            let mut c = c.to_vec();
            p.feed(&mut c, &mut |e| {
                let (kind, bytes) = match e {
                    Event::Output { pane, bytes } => (format!("out {pane} "), bytes),
                    Event::Reply(b) => ("reply ".to_string(), b),
                    other => return got.push(format!("{other:?}")),
                };
                // Pieces of one text are one text.
                let bytes: String = bytes.iter().map(|b| char::from(*b)).collect();
                match got.last_mut() {
                    Some(l) if l.starts_with(&kind) => l.push_str(&bytes),
                    _ => got.push(kind + &bytes),
                }
            });
        }
        got
    }

    /// As a tmux 3.2a on a lab host sent it.
    const REAL: &[u8] =
        b"%begin 1798304624 261 0\r\n%end 1798304624 261 0\r\n%session-changed $0 mxt1\r\n\
%begin 1798304631 278 1\r\n[a@b ~]$ ls\r\n%x\r\n\r\n%end 1798304631 278 1\r\n\
%layout-change @0 b69d,90x25,0,0,0 b69d,90x25,0,0,0 *\r\n\
%extended-output %0 1 : \\015\\033[K[a@b ~]$ \r\n\
%output %12 a\\134b\\015\\012\r\n\
%begin 1798304632 279 1\r\nparse error: unknown command: badcmd\r\n%error 1798304632 279 1\r\n\
%window-close @3\r\n%exit server exited\r\n%output %1 late\r\n";

    #[test]
    fn a_real_conversation_is_read_the_same_in_any_pieces() {
        let whole = read(REAL, REAL.len());
        assert_eq!(
            whole,
            [
                "Done { ours: false, ok: true }",
                "Note(Session)",
                "reply [a@b ~]$ ls\r\n%x\n\r\n",
                "Done { ours: true, ok: true }",
                "Note(Layout { window: 0, all: \"b69d,90x25,0,0,0\", shown: \"b69d,90x25,0,0,0\" })",
                "out 0 \r\x1b[K[a@b ~]$ ",
                "out 12 a\\b\r\n",
                "reply parse error: unknown command: badcmd\r\n",
                "Done { ours: true, ok: false }",
                "Note(WindowClosed(3))",
                "Note(Exit(\"server exited\"))",
            ]
        );
        for n in 1..60 {
            assert_eq!(read(REAL, n), whole, "in pieces of {n}");
        }
    }

    /// A captured screen can quote the protocol. Without the right numbers it is text; with them the connection ends
    /// at the real mark.
    #[test]
    fn text_that_looks_like_the_protocol_stays_text() {
        let quoted = b"%begin 5 7 1\n%end 5 6 1\n%output %3 x\n%exit\n%begin 9 9 1\n%end 5 7 1\n";
        assert_eq!(
            read(quoted, 7),
            [
                "reply %end 5 6 1\n%output %3 x\n%exit\n%begin 9 9 1\n",
                "Done { ours: true, ok: true }"
            ]
        );
        let guessed = b"%begin 5 7 1\n%end 5 7 1\n%output %3 x\n%end 5 7 1\n%output %3 y\n";
        assert_eq!(
            read(guessed, 9),
            ["Done { ours: true, ok: true }", "out 3 x", "Broken"]
        );
        // Opened again, so that the real end would fit; and no numbers at all.
        let again = b"%begin 5 7 1\n%end 5 7 1\n%begin 5 7 1\nrest\n%end 5 7 1\n";
        assert_eq!(read(again, 9), ["Done { ours: true, ok: true }", "Broken"]);
        assert_eq!(read(b"%begin x\n%output %3 x\n", 9), ["Broken"]);
    }

    #[test]
    fn long_and_odd_lines_cost_nothing() {
        let mut t = b"%window-add @".to_vec();
        t.extend(vec![b'1'; 1_000_000]);
        t.extend(b"\n%layout-change @x a b\n%pause %99999999999\n\n\xff\xfe\n%output %x hey\n%output  %1 a\n%output %1 b\\9c\\1\n");
        assert_eq!(read(&t, 4096), ["out 1 b9c"]);
        let mut p = Parser::default();
        let mut c = vec![b'%'; 1_000_000];
        p.feed(&mut c, &mut |_| panic!("nothing in it"));
        assert!(p.line.capacity() < 4 * MAX_LINE);
    }

    /// Bytes at random and pieces of real lines: no panic, and output never grows.
    #[test]
    fn noise_is_survived() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        for _ in 0..3000 {
            let mut t = Vec::new();
            for _ in 0..next() % 12 {
                let from = next() % REAL.len();
                let to = (from + next() % 60).min(REAL.len());
                t.extend_from_slice(&REAL[from..to]);
                if next() % 4 == 0 {
                    t.push(next() as u8);
                }
            }
            let (mut p, mut f, len) = (Parser::default(), TitleFilter::default(), t.len());
            let mut out = 0;
            for c in t.chunks_mut(1 + next() % 40) {
                p.feed(c, &mut |e| {
                    if let Event::Output { bytes, .. } = e {
                        out += bytes.len();
                        f.feed(bytes, &mut |_| {});
                    }
                });
            }
            assert!(out <= len);
        }
    }

    #[test]
    fn control_mode_is_found_after_a_greeting() {
        let all = b"Hello\x1b[0m\x1bP1\x1bP1000p%begin";
        for n in 1..all.len() {
            let (mut o, mut screen, mut at) = (Opening::default(), Vec::new(), None);
            for (i, c) in all.chunks(n).enumerate() {
                if let Some(k) = o.feed(c, &mut screen) {
                    at = Some(i * n + k);
                    break;
                }
            }
            assert_eq!(at, Some(all.len() - 6), "{n}");
            assert_eq!(screen, b"Hello\x1b[0m\x1bP1", "{n}");
        }
    }

    #[test]
    fn a_title_of_the_shell_is_not_printed() {
        let all = b"a\x1bkme@host:~\x1b\\b\x1b[1mc\x1bkx\x07d\x1b";
        for n in 1..all.len() {
            let (mut f, mut got) = (TitleFilter::default(), Vec::new());
            for c in all.chunks(n) {
                f.feed(c, &mut |b| got.extend_from_slice(b));
            }
            f.feed(b"[0m", &mut |b| got.extend_from_slice(b));
            assert_eq!(got, b"ab\x1b[1mcd\x1b[0m", "{n}");
        }
        let (mut f, mut got) = (TitleFilter::default(), 0);
        f.feed(b"\x1bk", &mut |_| ());
        f.feed(&vec![b'x'; 100_000], &mut |b| got += b.len());
        assert!(got > 98_000, "a title without an end ends");
    }
}
