//! A paste sent slowly (TERM-104), for consoles that lose characters when a whole configuration arrives at once: a
//! pause after each line, a pause after each block of characters, and if wanted a wait for the echo of a line or for
//! the prompt after it.
//!
//! [`Paced`] only decides; it has no clock, no timer and no session. Its owner asks [`Paced::next`] what to do now,
//! writes what it is given, and says [`Paced::sent`] once the bytes were taken. Bytes that weren't taken are given
//! again, so nothing is lost and nothing is sent twice.
//!
//! What the device shows is read from the screen, so the wait works the same for serial, Telnet and SSH. If it never
//! comes (a password isn't echoed, a pager waits for a key) the paste doesn't guess: it stays where it is and
//! [`Paced::stuck`] says so until the user goes on or cancels.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// What the next line waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Wait {
    #[default]
    Nothing,
    /// The line shows on the screen before its Enter is sent, and the cursor left it before the next line.
    Echo,
    /// The same, and then a prompt.
    Prompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pace {
    /// Pause after each line.
    pub line: Duration,
    /// Characters sent at once; 0: a whole line.
    pub block: usize,
    /// Pause after each block.
    pub pause: Duration,
    pub wait: Wait,
}

impl Pace {
    pub fn is_on(&self) -> bool {
        self.wait != Wait::Nothing
            || !self.line.is_zero()
            || (self.block > 0 && !self.pause.is_zero())
    }
}

/// What a paste reads from its terminal.
pub trait Screen {
    /// Grows with everything received.
    fn outputs(&self) -> u64;
    /// The text before the cursor on its line, soft wraps joined, at least its last [`TAIL`] characters. `None` in a
    /// full-screen program.
    fn before_cursor(&self) -> Option<String>;
    /// Everything written has left this computer. A pause starts then: a slow serial line takes longer to send a line
    /// than many pauses last.
    fn sent_out(&self) -> bool {
        true
    }
}

impl Screen for crate::Session {
    fn outputs(&self) -> u64 {
        self.pending.outputs.load(Ordering::Acquire)
    }
    fn before_cursor(&self) -> Option<String> {
        self.typed_line(TAIL)
    }
    fn sent_out(&self) -> bool {
        match &self.io {
            crate::Io::Pty { .. } => true,
            crate::Io::Stream(h) => h.sent_out(),
        }
    }
}

/// So much of a line's end is looked for on the screen: consoles that scroll a long line sideways show no more.
pub const TAIL: usize = 48;

/// Waiting for longer than this is [`Paced::stuck`].
pub const PATIENCE: Duration = Duration::from_secs(10);

/// A prompt counts once nothing more came for this long.
const CALM: Duration = Duration::from_millis(40);
/// How often to ask whether the bytes left.
const LEAVING: Duration = Duration::from_millis(5);
/// How often the screen is looked at while waiting, and once stuck.
const LOOK: Duration = Duration::from_millis(20);
const LOOK_STUCK: Duration = Duration::from_millis(250);

/// Most bytes kept of what follows a running paste (from other panes with shared input).
pub const MAX_FOLLOW: usize = 1024 * 1024;

const OPEN: &[u8] = b"\x1b[200~";
const CLOSE: &[u8] = b"\x1b[201~";

/// What didn't come for [`PATIENCE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stuck {
    /// The line just typed isn't on the screen, or the cursor is still on it after its Enter.
    Echo,
    /// The line was taken; its program may be waiting for an answer.
    Prompt,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Write these, then call [`Paced::sent`].
    Send(Vec<u8>),
    /// Ask again after this time.
    Wait(Duration),
    Done,
}

enum Item {
    Open,
    /// Lines ending in CR; `at`: the first byte not sent. `waits`: not inside a bracketed paste, which a program reads
    /// as a whole before it shows any of it.
    Text {
        text: String,
        at: usize,
        waits: bool,
    },
    Close,
    /// Keys: never cut, because a pause inside an escape sequence changes its meaning.
    Keys(Vec<u8>),
}

/// The screen as it was right before bytes were sent.
#[derive(Default)]
struct Before {
    outputs: u64,
    text: Option<String>,
}

enum For {
    /// The end of the line just typed; empty: any output.
    Line(String),
    /// The cursor on another line (`empty`: the line had no text, so any output), and then a prompt.
    Enter { empty: bool, prompt: bool },
}

struct Waiting {
    what: For,
    before: Before,
    since: Instant,
    /// The last output seen and when.
    calm: (u64, Instant),
}

pub struct Paced {
    pace: Pace,
    queue: VecDeque<Item>,
    before: Before,
    waiting: Option<Waiting>,
    not_before: Instant,
    /// The pause that begins once the bytes left.
    pause: Option<Duration>,
    /// Characters of the current line sent.
    typed: usize,
    /// Inside a bracketed paste.
    open: bool,
    /// The last character of the prompt the paste began at, if it isn't a letter or a digit.
    prompt_end: Option<char>,
    follow: usize,
    /// How many of the last items, and of the lines, came with that.
    later: (usize, usize),
    /// The bytes sent last were of the first text.
    sent_first: bool,
    /// The owner presses Enter once all is sent: the end of the text, which has to show on the screen first if the pace
    /// waits for that, and [`Screen::outputs`] when the paste began.
    enter: Option<(String, u64)>,
    line: usize,
    lines: usize,
}

/// Pasted text as it is typed: line ends are Enter, and no ESC, so it can't close a bracketed paste early.
pub fn clean(text: &str) -> String {
    (text.replace("\r\n", "\r").replace('\n', "\r").chars())
        .filter(|c| *c != '\x1b')
        .collect()
}

fn count_lines(text: &str) -> usize {
    text.matches('\r').count() + usize::from(!text.is_empty() && !text.ends_with('\r'))
}

impl Paced {
    /// `bracketed`: the program asked for bracketed pastes. Such a program takes the text as one block, so there is
    /// nothing to wait for between its lines; the pauses still apply.
    pub fn new(
        text: &str,
        bracketed: bool,
        pace: Pace,
        now: Instant,
        screen: &dyn Screen,
    ) -> Paced {
        let prompt_end = (screen.before_cursor())
            .and_then(|t| t.trim_end().chars().last())
            .filter(|c| !c.is_alphanumeric());
        let mut p = Paced {
            pace,
            queue: VecDeque::new(),
            before: Before::default(),
            waiting: None,
            not_before: now,
            pause: None,
            typed: 0,
            open: false,
            prompt_end,
            follow: 0,
            later: (0, 0),
            sent_first: false,
            enter: None,
            line: 0,
            lines: 0,
        };
        p.push(clean(text), bracketed);
        p
    }

    /// Its owner presses Enter behind this one-line text: [`Next::Done`] comes when that is due.
    pub fn before_enter(mut self, text: &str, screen: &dyn Screen) -> Paced {
        self.enter = Some((tail(&clean(text)), screen.outputs()));
        self
    }

    fn push(&mut self, text: String, bracketed: bool) {
        if text.is_empty() {
            return;
        }
        self.lines += count_lines(&text);
        if bracketed {
            self.queue.push_back(Item::Open);
        }
        self.queue.push_back(Item::Text {
            text,
            at: 0,
            waits: !bracketed,
        });
        if bracketed {
            self.queue.push_back(Item::Close);
        }
    }

    fn room(&mut self, more: usize) -> bool {
        let ok = self.follow + more <= MAX_FOLLOW;
        if ok {
            self.follow += more;
        }
        ok
    }

    /// Another paste, sent after this one at the same pace. `false`: there is no room for it.
    #[must_use]
    pub fn follow_text(&mut self, text: &str, bracketed: bool) -> bool {
        let ok = self.room(text.len());
        if ok {
            let before = (self.queue.len(), self.lines);
            self.push(clean(text), bracketed);
            self.later.0 += self.queue.len() - before.0;
            self.later.1 += self.lines - before.1;
        }
        ok
    }

    /// The first text is being sent, or what it waits for belongs to it.
    pub fn first_runs(&self) -> bool {
        self.queue.len() > self.later.0
            || (self.sent_first && (self.waiting.is_some() || self.enter.is_some()))
    }

    /// Takes back what follows the first text while that runs. Whether there was anything.
    pub fn drop_later(&mut self) -> bool {
        let any = self.first_runs() && self.later.0 > 0;
        if any {
            let own = self.queue.len().saturating_sub(self.later.0);
            self.queue.truncate(own);
            self.lines -= self.later.1;
            (self.later, self.follow) = ((0, 0), 0);
        }
        any
    }

    /// Keys, sent after the paste. `false`: there is no room for them.
    #[must_use]
    pub fn follow_keys(&mut self, keys: &[u8]) -> bool {
        let ok = self.room(keys.len());
        if ok {
            self.queue.push_back(Item::Keys(keys.to_vec()));
            self.later.0 += 1;
        }
        ok
    }

    /// The lines sent and all lines.
    pub fn progress(&self) -> (usize, usize) {
        (self.line, self.lines)
    }

    /// The same for the first text while it runs, and then for what follows it.
    pub fn progress_apart(&self) -> (usize, usize) {
        let own = self.lines - self.later.1;
        if self.first_runs() || self.later.1 == 0 {
            (self.line.min(own), own)
        } else {
            (self.line.saturating_sub(own), self.later.1)
        }
    }

    /// Whether a part of the next line was sent already.
    pub fn in_a_line(&self) -> bool {
        self.typed > 0
    }

    /// Inside a bracketed paste: what was sent waits at the prompt, its line breaks run nothing.
    pub fn in_a_block(&self) -> bool {
        self.open
    }

    /// What it waits for is overdue.
    pub fn stuck(&self, now: Instant) -> Option<Stuck> {
        let w = (self.waiting.as_ref()).filter(|w| now.duration_since(w.since) >= PATIENCE)?;
        Some(match w.what {
            For::Enter { prompt: true, .. } => Stuck::Prompt,
            _ => Stuck::Echo,
        })
    }

    /// The user says to go on without it.
    pub fn go_on(&mut self) {
        self.waiting = None;
    }

    /// Ends the paste: none of its text may be sent any more. A program inside a bracketed paste still needs these
    /// bytes, or it takes everything typed later for pasted text.
    pub fn cancel(self) -> Option<&'static [u8]> {
        self.open.then_some(CLOSE)
    }

    pub fn next(&mut self, now: Instant, screen: &dyn Screen) -> Next {
        if self.queue.is_empty() && self.enter.is_none() {
            return Next::Done;
        }
        if let Some(pause) = self.pause {
            if !screen.sent_out() {
                return Next::Wait(LEAVING);
            }
            self.pause = None;
            self.not_before = now + pause;
        }
        if let Some(w) = &mut self.waiting {
            if !w.over(now, screen, self.prompt_end) {
                let quiet = now.duration_since(w.calm.1) > CALM;
                return Next::Wait(if quiet && now.duration_since(w.since) >= PATIENCE {
                    LOOK_STUCK
                } else {
                    LOOK
                });
            }
            self.waiting = None;
        }
        if now < self.not_before {
            return Next::Wait(self.not_before - now);
        }
        if self.queue.is_empty() {
            return Next::Done;
        }
        // Read before the bytes go out: an echo can be faster than anything after it.
        self.before = Before {
            outputs: screen.outputs(),
            text: self.waits().then(|| screen.before_cursor()).flatten(),
        };
        Next::Send(self.bytes().to_vec())
    }

    fn waits(&self) -> bool {
        self.pace.wait != Wait::Nothing
            && matches!(self.queue.front(), Some(Item::Text { waits: true, .. }))
    }

    /// The bytes to send now: a block, at most up to the end of its line. With a wait the Enter goes alone.
    fn bytes(&self) -> &[u8] {
        let (text, at) = match self.queue.front() {
            None => return b"",
            Some(Item::Open) => return OPEN,
            Some(Item::Close) => return CLOSE,
            Some(Item::Keys(k)) => return k,
            Some(Item::Text { text, at, .. }) => (text, *at),
        };
        let rest = &text[at..];
        let line = match rest.find('\r') {
            Some(0) => 1,
            Some(end) => end + usize::from(!self.waits()),
            None => rest.len(),
        };
        let block = match self.pace.block {
            0 => line,
            n => rest.char_indices().nth(n).map_or(rest.len(), |(i, _)| i),
        };
        &rest.as_bytes()[..line.min(block)]
    }

    /// The bytes of the last [`Next::Send`] were taken at `now`.
    pub fn sent(&mut self, now: Instant) {
        self.count(now);
        let echo = self.pace.wait != Wait::Nothing && self.queue.is_empty();
        if let Some((end, outputs)) = self.enter.as_ref().filter(|_| echo) {
            self.waiting = Some(Waiting {
                what: For::Line(end.clone()),
                before: Before {
                    outputs: *outputs,
                    text: None,
                },
                since: now,
                calm: (*outputs, now),
            });
        }
    }

    fn count(&mut self, now: Instant) {
        let waits = self.waits();
        self.sent_first = self.queue.len() > self.later.0;
        let n = self.bytes().len();
        let enter = self.bytes().ends_with(b"\r");
        self.pause = Some(if enter {
            self.pace.line.max(self.pace.pause)
        } else {
            self.pace.pause
        });
        let Some(Item::Text { text, at, .. }) = self.queue.front_mut() else {
            self.open = matches!(self.queue.pop_front(), Some(Item::Open));
            return;
        };
        self.typed += text[*at..*at + n].chars().count();
        *at += n;
        let typed = self.typed;
        let end_of_line = text[*at..].starts_with('\r');
        let what = if enter {
            self.line += 1;
            self.typed = 0;
            Some(For::Enter {
                empty: typed == 1,
                prompt: self.pace.wait == Wait::Prompt,
            })
        } else {
            end_of_line.then(|| For::Line(tail(&text[..*at])))
        };
        if text.len() == *at {
            self.line += usize::from(!enter && self.enter.is_none());
            self.queue.pop_front();
        }
        self.waiting = what.filter(|_| waits).map(|what| {
            let before = std::mem::take(&mut self.before);
            Waiting {
                what,
                calm: (before.outputs, now),
                before,
                since: now,
            }
        });
    }
}

/// Whether `line` ends as the prompts of most shells and devices do.
pub fn ends_like_prompt(line: &str) -> bool {
    line.trim_end().ends_with(['#', '>', '$', '%'])
}

/// The end of the last line of `sent` as the screen will show it; empty if that can't be told (a Tab completes, a
/// control character isn't shown).
fn tail(sent: &str) -> String {
    let line = sent.rsplit('\r').next().unwrap_or(sent);
    if line.chars().any(char::is_control) {
        return String::new();
    }
    let skip = line.chars().count().saturating_sub(TAIL);
    line.chars().skip(skip).collect()
}

impl Waiting {
    fn over(&mut self, now: Instant, screen: &dyn Screen, prompt_end: Option<char>) -> bool {
        let outputs = screen.outputs();
        if outputs != self.calm.0 {
            self.calm = (outputs, now);
        }
        if outputs == self.before.outputs {
            return false;
        }
        let Some(text) = screen.before_cursor() else {
            return true;
        };
        match &self.what {
            For::Line(tail) => text.ends_with(tail.as_str()),
            For::Enter { empty, prompt } => {
                let left = *empty || Some(&text) != self.before.text.as_ref();
                let at_prompt = || {
                    let end = text.trim_end().chars().last();
                    (ends_like_prompt(&text) || (end.is_some() && end == prompt_end))
                        && now.duration_since(self.calm.1) >= CALM
                };
                left && (!prompt || at_prompt())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// A console with a line on screen: it shows what it is told to echo, when it is told.
    #[derive(Default)]
    struct Console {
        outputs: Cell<u64>,
        line: RefCell<String>,
        full_screen: Cell<bool>,
        leaving: Cell<bool>,
    }

    impl Console {
        fn show(&self, text: &str) {
            self.outputs.set(self.outputs.get() + 1);
            for c in text.chars() {
                match c {
                    '\n' => self.line.borrow_mut().clear(),
                    c => self.line.borrow_mut().push(c),
                }
            }
        }
    }

    impl Screen for Console {
        fn outputs(&self) -> u64 {
            self.outputs.get()
        }
        fn before_cursor(&self) -> Option<String> {
            (!self.full_screen.get()).then(|| self.line.borrow().clone())
        }
        fn sent_out(&self) -> bool {
            !self.leaving.get()
        }
    }

    const MS: Duration = Duration::from_millis(1);

    fn pace(line: u32, block: usize, pause: u32, wait: Wait) -> Pace {
        Pace {
            line: MS * line,
            block,
            pause: MS * pause,
            wait,
        }
    }

    /// Runs to the end or to a wait of `limit`; returns what was sent and at which millisecond.
    fn run(p: &mut Paced, now: &mut Instant, c: &Console, limit: Duration) -> Vec<(u128, String)> {
        let (start, mut out) = (*now, Vec::new());
        loop {
            match p.next(*now, c) {
                Next::Done => return out,
                Next::Wait(d) => {
                    if now.duration_since(start) >= limit {
                        return out;
                    }
                    *now += d;
                }
                Next::Send(b) => {
                    out.push((
                        now.duration_since(start).as_millis(),
                        String::from_utf8(b).expect("whole characters"),
                    ));
                    p.sent(*now);
                }
            }
        }
    }

    fn sent(v: &[(u128, String)]) -> Vec<&str> {
        v.iter().map(|(_, s)| s.as_str()).collect()
    }

    const LONG: Duration = Duration::from_secs(3600);

    #[test]
    fn lines_and_blocks_keep_their_distance() {
        let c = Console::default();
        let mut now = Instant::now();
        let mut p = Paced::new(
            "one\r\ntwo\n\nlast",
            false,
            pace(100, 0, 0, Wait::Nothing),
            now,
            &c,
        );
        assert_eq!(p.progress(), (0, 4));
        let out = run(&mut p, &mut now, &c, LONG);
        let want = [(0, "one\r"), (100, "two\r"), (200, "\r"), (300, "last")];
        assert_eq!(out, want.map(|(t, s)| (t, s.to_string())));
        assert_eq!(p.progress(), (4, 4));

        let mut p = Paced::new(
            "абвгд\nx\u{1b}y\n",
            false,
            pace(50, 2, 10, Wait::Nothing),
            now,
            &c,
        );
        let out = run(&mut p, &mut now, &c, LONG);
        let want = [(0, "аб"), (10, "вг"), (20, "д\r"), (70, "xy"), (80, "\r")];
        assert_eq!(
            out,
            want.map(|(t, s)| (t, s.to_string())),
            "no ESC, no cut character"
        );
        assert!(!pace(0, 5, 0, Wait::Nothing).is_on() && !Pace::default().is_on());
        assert!(pace(0, 0, 0, Wait::Echo).is_on() && pace(1, 0, 0, Wait::Nothing).is_on());
    }

    /// Bytes that weren't taken are offered again, the same ones.
    #[test]
    fn what_was_not_taken_comes_again() {
        let c = Console::default();
        let now = Instant::now();
        let mut p = Paced::new("ab\ncd\n", false, pace(5, 0, 0, Wait::Nothing), now, &c);
        for _ in 0..3 {
            assert_eq!(p.next(now, &c), Next::Send(b"ab\r".to_vec()));
        }
        p.sent(now);
        assert_eq!(p.next(now, &c), Next::Wait(MS * 5));
        assert_eq!(p.next(now + MS * 5, &c), Next::Send(b"cd\r".to_vec()));
    }

    /// 80 characters at 9600 baud take 83 ms: a pause of 50 ms counted from the write would be none at all.
    #[test]
    fn a_pause_begins_when_the_bytes_have_left() {
        let c = Console::default();
        let mut now = Instant::now();
        let mut p = Paced::new("ab\ncd\n", false, pace(50, 0, 0, Wait::Nothing), now, &c);
        c.leaving.set(true);
        assert_eq!(sent(&run(&mut p, &mut now, &c, MS * 83)), ["ab\r"]);
        c.leaving.set(false);
        assert_eq!(run(&mut p, &mut now, &c, LONG), [(50, "cd\r".to_string())]);
    }

    #[test]
    fn the_next_line_waits_for_the_echo_of_this_one() {
        let c = Console::default();
        c.show("sw1#");
        let mut now = Instant::now();
        let mut p = Paced::new(
            "vlan 10\n\nname x",
            false,
            pace(0, 0, 0, Wait::Echo),
            now,
            &c,
        );
        let step = MS * 200;
        assert_eq!(sent(&run(&mut p, &mut now, &c, step)), ["vlan 10"]);
        c.show("vlan");
        assert!(run(&mut p, &mut now, &c, step).is_empty(), "half an echo");
        c.show(" 10");
        assert_eq!(sent(&run(&mut p, &mut now, &c, step)), ["\r"]);
        assert!(
            run(&mut p, &mut now, &c, step).is_empty(),
            "still on its line"
        );
        c.show("\nsw1#");
        assert_eq!(
            sent(&run(&mut p, &mut now, &c, step)),
            ["\r"],
            "the empty line"
        );
        c.show("\nsw1#");
        assert_eq!(sent(&run(&mut p, &mut now, &c, step)), ["name x"]);
        assert_eq!(p.next(now, &c), Next::Done, "nothing follows its last text");
    }

    #[test]
    fn a_prompt_must_be_back_and_quiet() {
        let c = Console::default();
        c.show("sw1#");
        let mut now = Instant::now();
        let mut p = Paced::new(
            "conf t #\nexit\n",
            false,
            pace(0, 0, 0, Wait::Prompt),
            now,
            &c,
        );
        let step = MS * 200;
        run(&mut p, &mut now, &c, step);
        c.show("conf t #");
        assert_eq!(sent(&run(&mut p, &mut now, &c, step)), ["\r"]);
        assert!(
            run(&mut p, &mut now, &c, step).is_empty(),
            "the line itself ends in #"
        );
        c.show("\nEnter commands, one per line.");
        assert!(run(&mut p, &mut now, &c, step).is_empty());
        c.show("\nsw1(config)#");
        assert_eq!(p.next(now, &c), Next::Wait(LOOK), "more may come");
        assert_eq!(sent(&run(&mut p, &mut now, &c, step)), ["exit"]);

        // Another kind of prompt: the one the paste began at.
        let c = Console::default();
        c.show("ftp:");
        let mut p = Paced::new("a\nb", false, pace(0, 0, 0, Wait::Prompt), now, &c);
        run(&mut p, &mut now, &c, step);
        c.show("a");
        run(&mut p, &mut now, &c, step);
        c.show("\nftp: ");
        assert_eq!(sent(&run(&mut p, &mut now, &c, step)), ["b"]);

        // A pager: the line was taken, and what answers the program is the user's.
        let mut p = Paced::new("sh run\nx", false, pace(0, 0, 0, Wait::Prompt), now, &c);
        run(&mut p, &mut now, &c, step);
        c.show("sh run");
        run(&mut p, &mut now, &c, step);
        c.show("\nhostname sw1\n --More-- ");
        assert!(run(&mut p, &mut now, &c, PATIENCE).is_empty());
        assert_eq!(p.stuck(now), Some(Stuck::Prompt));
        c.show("\nend\nsw1#");
        assert_eq!(sent(&run(&mut p, &mut now, &c, step)), ["x"]);
    }

    #[test]
    fn it_never_goes_on_blindly() {
        let c = Console::default();
        let mut now = Instant::now();
        let mut p = Paced::new("secret\nnext\n", false, pace(0, 0, 0, Wait::Echo), now, &c);
        let out = run(&mut p, &mut now, &c, Duration::from_secs(600));
        assert_eq!(sent(&out), ["secret"]);
        assert_eq!(p.stuck(now), Some(Stuck::Echo));
        assert!(p.in_a_line());
        assert_eq!(p.next(now, &c), Next::Wait(LOOK_STUCK));
        p.go_on();
        assert_eq!(p.stuck(now), None);
        assert_eq!(sent(&run(&mut p, &mut now, &c, MS)), ["\r"]);

        // A Tab or a full-screen program: any output is an echo.
        c.show("x");
        let mut p = Paced::new("sh\tver\na\nb", false, pace(0, 0, 0, Wait::Echo), now, &c);
        run(&mut p, &mut now, &c, MS);
        c.show("show version");
        assert_eq!(sent(&run(&mut p, &mut now, &c, MS * 30)), ["\r"]);
        c.full_screen.set(true);
        c.show("");
        assert_eq!(sent(&run(&mut p, &mut now, &c, MS * 30)), ["a"]);
    }

    #[test]
    fn a_bracketed_paste_stays_whole_and_is_closed_by_a_cancel() {
        let c = Console::default();
        let mut now = Instant::now();
        let mut p = Paced::new("a\nb", true, pace(10, 0, 0, Wait::Prompt), now, &c);
        let out = run(&mut p, &mut now, &c, LONG);
        assert_eq!(sent(&out), ["\x1b[200~", "a\r", "b", "\x1b[201~"]);
        assert_eq!(p.cancel(), None);

        let mut p = Paced::new("a\nb", true, pace(10, 0, 0, Wait::Nothing), now, &c);
        run(&mut p, &mut now, &c, Duration::ZERO);
        assert_eq!(p.progress(), (1, 2));
        assert_eq!(p.cancel(), Some(CLOSE));
        assert_eq!(
            Paced::new("a", true, Pace::default(), now, &c).cancel(),
            None
        );
    }

    #[test]
    fn what_follows_keeps_its_order_and_has_a_limit() {
        let c = Console::default();
        let mut now = Instant::now();
        let mut p = Paced::new("one\n", false, pace(10, 2, 1, Wait::Nothing), now, &c);
        assert!(p.follow_keys(b"\x1b[A") && p.follow_keys(b"\r") && p.follow_text("two", false));
        let out = run(&mut p, &mut now, &c, LONG);
        assert_eq!(sent(&out), ["on", "e\r", "\x1b[A", "\r", "tw", "o"]);
        assert!(!p.follow_text(&"x".repeat(MAX_FOLLOW), false));
        assert_eq!(p.next(now, &c), Next::Done, "refused as a whole");
    }

    /// Stopped where it came from, what follows is taken back; the first text goes on.
    #[test]
    fn what_follows_can_be_taken_back() {
        let c = Console::default();
        let mut now = Instant::now();
        let start = |now| Paced::new("one\ntwo\n", true, pace(10, 0, 0, Wait::Nothing), now, &c);
        let mut p = start(now);
        assert!(p.follow_text("three\n", true) && p.follow_keys(b"x"));
        assert_eq!(p.progress(), (0, 3));
        assert!(p.drop_later());
        assert_eq!(p.progress(), (0, 2));
        assert!(p.follow_keys(b"y"), "and there is room again");
        let out = run(&mut p, &mut now, &c, LONG);
        assert_eq!(
            sent(&out),
            ["\x1b[200~", "one\r", "two\r", "\x1b[201~", "y"]
        );
        // Only the later one is left: that is no longer the first text's.
        let mut p = start(now);
        assert!(p.follow_text("three\nfour\n", false));
        while p.progress().0 < 3 {
            run(&mut p, &mut now, &c, Duration::ZERO);
            now += Duration::from_millis(10);
        }
        assert!(!p.drop_later());
        assert_eq!(p.progress(), (3, 4));
    }

    /// The first text is over when its last answer came, not when its last line left.
    #[test]
    fn the_first_text_ends_with_its_last_wait() {
        let c = Console::default();
        c.show("r1#");
        let mut now = Instant::now();
        let mut p = Paced::new("erase\n", false, pace(0, 0, 0, Wait::Prompt), now, &c);
        assert!(p.follow_text("one\ntwo", false));
        assert_eq!(p.progress_apart(), (0, 1));
        run(&mut p, &mut now, &c, MS);
        c.show("erase");
        run(&mut p, &mut now, &c, MS);
        c.show("\nErase all? ");
        run(&mut p, &mut now, &c, PATIENCE * 2);
        assert_eq!(p.stuck(now), Some(Stuck::Prompt));
        assert!(p.first_runs(), "its own program asks");
        assert_eq!((p.progress(), p.progress_apart()), ((1, 3), (1, 1)));
        p.go_on();
        assert!(!p.first_runs());
        assert_eq!(p.progress_apart(), (0, 2));
    }

    /// An Enter of the owner is due when all pauses are over and, if the pace waits, the text shows.
    #[test]
    fn an_enter_behind_the_text_waits_for_it() {
        for bracketed in [false, true] {
            let c = Console::default();
            c.show("r1#");
            let mut now = Instant::now();
            let pace = pace(0, 3, 50, Wait::Echo);
            let mut p = Paced::new("uptime", bracketed, pace, now, &c).before_enter("uptime", &c);
            let out = run(&mut p, &mut now, &c, PATIENCE * 2);
            assert!(!sent(&out).concat().contains('\r'));
            assert_eq!(p.next(now, &c), Next::Wait(LOOK_STUCK), "{bracketed}");
            assert_eq!((p.stuck(now), p.first_runs()), (Some(Stuck::Echo), true));
            assert_eq!((p.progress(), p.in_a_line()), ((0, 1), true));
            c.show("upt");
            assert_ne!(p.next(now, &c), Next::Done);
            c.show("ime");
            assert_eq!(p.next(now, &c), Next::Done);
        }
        let c = Console::default();
        let mut now = Instant::now();
        let slow = pace(0, 3, 50, Wait::Nothing);
        let mut p = Paced::new("uptime", false, slow, now, &c).before_enter("uptime", &c);
        let start = now;
        run(&mut p, &mut now, &c, LONG);
        assert_eq!(now - start, MS * 100, "also the last pause");
    }

    /// Whatever the pace, exactly the text arrives.
    #[test]
    fn nothing_is_lost_or_doubled() {
        let text = "interface Gi0/1\n description \u{e4}\u{4e16}\u{1f600} x\n\n\nend\n#";
        for block in 0..9 {
            for wait in [Wait::Nothing, Wait::Echo, Wait::Prompt] {
                let c = Console::default();
                let mut now = Instant::now();
                let mut p = Paced::new(text, false, pace(3, block, 1, wait), now, &c);
                let mut got = String::new();
                for _ in 0..100_000 {
                    match p.next(now, &c) {
                        Next::Done => break,
                        Next::Wait(d) => now += d,
                        Next::Send(b) => {
                            let s = String::from_utf8(b).expect("utf-8");
                            c.show(&s.replace('\r', "\nsw#"));
                            got.push_str(&s);
                            p.sent(now);
                        }
                    }
                }
                assert_eq!(got, text.replace('\n', "\r"), "{block} {wait:?}");
            }
        }
    }
}
