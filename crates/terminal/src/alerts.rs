//! "A long command ended" and "a program asks for you" (TERM-145), as facts without any UI in them.
//!
//! What can make an [`Alert`]:
//! - OSC 133 marks: a command counts from `C` (its output starts) to `D` (it ended), see [`Watch`];
//! - a message a program sends for the user: OSC 9 (`9;text`) and OSC 777 (`777;notify;title;body`);
//! - BEL (its own notice, [`crate::Notice::Bell`]);
//! - a word of the user's appeared in the output (AUTO-101): found outside, see [`AlertSlot::put_found`];
//! - "tell me when it goes quiet": output came, then none for [`QUIET_AFTER`]. For hosts whose shell sends no marks.
//!
//! The first two are found on the thread that reads the session's output. They go through one bounded [`AlertSlot`] and
//! at most one [`crate::Notice::Alert`] is in flight, so a flood costs nothing more than the bytes themselves. No
//! allocation there, and no timer: the clock is read at a `C` or `D` mark, and once per chunk only while "tell me when
//! it goes quiet" is armed.
//!
//! Everything a program sends here is untrusted: marks can be fake, texts can say anything. So an alert only marks a
//! tab or shows a note under our own name for the session; nothing acts on it by itself, and [`clean`] takes out
//! whatever could hide or reorder text.

use crate::osc_filter::Mark;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Commands shorter than this never make an alert, whatever the setting says (its smallest choice).
pub const MIN_LONG: Duration = Duration::from_secs(5);
/// "Tell me when it goes quiet": this long without output.
pub const QUIET_AFTER: Duration = Duration::from_secs(15);
/// Longest OSC 9 or OSC 777 message kept, in bytes; the rest is cut.
pub const MAX_MESSAGE: usize = 512;
/// Longest text of a program that is shown, in characters.
pub const MAX_SHOWN: usize = 120;

/// Something the user may want to know about a session he isn't looking at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alert {
    CommandDone {
        took: Duration,
        /// `None`: the shell didn't say.
        exit: Option<i32>,
    },
    /// A program's own message, already [`clean`]; one of the two may be empty.
    Message {
        title: String,
        body: String,
    },
    Bell,
    /// A word the user watches for is in this line of output, already [`clean`].
    Found {
        word: String,
        line: String,
    },
    /// Output came, then none for [`QUIET_AFTER`].
    Quiet,
}

/// What an alert says about its pane, the least important first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Done,
    Failed,
    /// A program asks for the user, or stopped writing.
    Waiting,
}

impl Alert {
    pub fn state(&self) -> State {
        match self {
            Alert::CommandDone { exit, .. } => match exit {
                None | Some(0) => State::Done,
                Some(_) => State::Failed,
            },
            Alert::Message { .. } | Alert::Bell | Alert::Found { .. } | Alert::Quiet => {
                State::Waiting
            }
        }
    }

    /// Whether a pane that shows `old` shows this one from now on. The newest fact wins, except that a bare bell never
    /// hides a message, and quiet never hides anything (a command that ended is quiet too).
    pub fn replaces(&self, old: &Alert) -> bool {
        match self {
            Alert::CommandDone { .. } | Alert::Message { .. } | Alert::Found { .. } => true,
            Alert::Bell => old.state() != State::Waiting,
            Alert::Quiet => false,
        }
    }
}

/// Which sequence a message came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Osc9,
    Osc777,
}

/// Whether `payload` (what follows `9;` or `777;`) is a message for the user. ConEmu gave `9;<number>` and
/// `9;<number>;…` other meanings (`9;4` progress, `9;9` working directory), and `777` has more words than `notify`.
pub fn is_message(source: Source, payload: &[u8]) -> bool {
    match source {
        Source::Osc9 => {
            let digits = payload.iter().take_while(|b| b.is_ascii_digit()).count();
            !payload.is_empty() && (digits == 0 || payload.get(digits).is_some_and(|b| *b != b';'))
        }
        Source::Osc777 => payload.starts_with(b"notify;"),
    }
}

/// The message in `payload`, cleaned. `None` when it isn't one or nothing of it can be shown.
fn message(source: Source, payload: &[u8]) -> Option<Alert> {
    if !is_message(source, payload) {
        return None;
    }
    let (title, body) = match source {
        Source::Osc9 => (&[][..], payload),
        Source::Osc777 => {
            let rest = payload.get(b"notify;".len()..)?;
            match rest.iter().position(|b| *b == b';') {
                Some(k) => (&rest[..k], &rest[k + 1..]),
                None => (rest, &[][..]),
            }
        }
    };
    let text = |b: &[u8]| {
        // A message cut at the cap may end in half a character.
        let s = String::from_utf8_lossy(b);
        clean(s.trim_end_matches('\u{FFFD}'))
    };
    let (title, body) = (text(title), text(body));
    (!title.is_empty() || !body.is_empty()).then_some(Alert::Message { title, body })
}

/// Characters that are not drawn but change what is: bidi controls, zero-width and other format characters, blank
/// fillers, tags, and our own mark sentinels.
fn hidden(c: char) -> bool {
    crate::marks::is_sentinel(c)
        || matches!(c,
            '\u{AD}' | '\u{34F}' | '\u{600}'..='\u{605}' | '\u{61C}' | '\u{6DD}' | '\u{70F}' | '\u{890}'..='\u{891}'
            | '\u{8E2}' | '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
            | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

/// Untrusted text as one line of at most [`MAX_SHOWN`] characters: controls and every kind of space become one space,
/// characters nobody sees go.
pub fn clean(text: &str) -> String {
    clean_to(text, MAX_SHOWN)
}

/// [`clean`] with another limit.
pub(crate) fn clean_to(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    let mut gap = false;
    for c in text.chars().filter(|c| !hidden(*c)) {
        if c.is_control() || c.is_whitespace() {
            gap = n > 0;
            continue;
        }
        if n + usize::from(gap) >= max {
            // Room for the mark that says there was more.
            while n >= max {
                out.pop();
                n -= 1;
            }
            out.push('\u{2026}');
            return out;
        }
        if gap {
            out.push(' ');
            n += 1;
            gap = false;
        }
        out.push(c);
        n += 1;
    }
    out
}

/// A message's title and body as one line, still at most [`MAX_SHOWN`] characters.
pub fn one_line(title: &str, body: &str) -> String {
    match (title.is_empty(), body.is_empty()) {
        (true, _) => clean(body),
        (_, true) => clean(title),
        _ => clean(&format!("{title}: {body}")),
    }
}

/// Follows the commands of one session by its marks, on the thread that reads its output.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    started: Option<Instant>,
}

impl Watch {
    /// The clock is read only when it matters: at the first `C` of a command and at its `D`.
    pub(crate) fn mark(&mut self, mark: Mark, slot: &AlertSlot, now: impl Fn() -> Instant) {
        match mark {
            // A prompt without a `D` before it: that command's end was never told.
            Mark::PromptStart => self.started = None,
            Mark::CommandStart => {}
            Mark::OutputStart => {
                if self.started.is_none() {
                    self.started = Some(now());
                }
            }
            Mark::CommandEnd(exit) => {
                let Some(started) = self.started.take() else {
                    return;
                };
                let took = now().saturating_duration_since(started);
                if took >= MIN_LONG {
                    slot.put_command(Alert::CommandDone { took, exit });
                }
            }
        }
    }
}

struct Held {
    command: Option<Alert>,
    /// The latest message, as received; read only when the UI takes it.
    message: Option<(Source, usize)>,
    bytes: [u8; MAX_MESSAGE],
    /// The latest hit: the word as the user wrote it, and how much of its line is kept.
    found: Option<(Arc<str>, usize)>,
    line: [u8; MAX_MESSAGE],
}

/// "Tell me when it goes quiet" is off.
const OFF: u64 = 0;
/// Armed, no output since.
const ARMED: u64 = 1;
/// From here on: the time of the last output in ms. It starts [`QUIET_AFTER`] late, so the smallest value is always old.
const FIRST: u64 = 2;

/// What "tell me when it goes quiet" is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quiet {
    Off,
    /// Armed, and no output came yet: nothing to wait for.
    NoOutputYet,
    /// Output came; without more of it the session counts as quiet after this long (zero: now).
    In(Duration),
}

/// What the reading thread found, until the UI takes it: the latest of each kind, in fixed memory.
pub struct AlertSlot {
    /// Sends the notice; called at most once until [`AlertSlot::take`].
    wake: Box<dyn Fn() + Send + Sync>,
    flag: AtomicBool,
    held: Mutex<Held>,
    quiet: AtomicU64,
    base: Instant,
    /// Anti-idle (SSH-115): the last output and the last input in ms, kept only while it is on.
    clocks: AtomicBool,
    last_output: AtomicU64,
    last_input: AtomicU64,
}

impl Default for AlertSlot {
    fn default() -> Self {
        AlertSlot::new(|| {})
    }
}

impl AlertSlot {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> AlertSlot {
        let slot = AlertSlot {
            wake: Box::new(wake),
            flag: AtomicBool::new(false),
            held: Mutex::new(Held {
                command: None,
                message: None,
                bytes: [0; MAX_MESSAGE],
                found: None,
                line: [0; MAX_MESSAGE],
            }),
            quiet: AtomicU64::new(OFF),
            base: Instant::now(),
            clocks: AtomicBool::new(false),
            last_output: AtomicU64::new(0),
            last_input: AtomicU64::new(0),
        };
        // macOS makes the lock's own memory at its first use: here, not on the output path.
        drop(slot.held());
        slot
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn raise(&self) {
        if crate::notice::Pending::raise(&self.flag) {
            (self.wake)();
        }
    }

    fn put_command(&self, alert: Alert) {
        self.held().command = Some(alert);
        self.raise();
    }

    /// Keeps a program's message if it is one (the latest wins).
    pub(crate) fn put_message(&self, source: Source, payload: &[u8]) {
        if !is_message(source, payload) {
            return;
        }
        {
            let mut held = self.held();
            let n = payload.len().min(MAX_MESSAGE);
            held.bytes[..n].copy_from_slice(&payload[..n]);
            held.message = Some((source, n));
        }
        self.raise();
    }

    /// A word the user watches for is in `line` (untrusted). Called on the thread that reads the output; the latest wins.
    pub fn put_found(&self, word: &Arc<str>, line: &str) {
        {
            let mut held = self.held();
            let n = line.len().min(MAX_MESSAGE);
            held.line[..n].copy_from_slice(&line.as_bytes()[..n]);
            held.found = Some((word.clone(), n));
        }
        self.raise();
    }

    /// The latest hit of [`AlertSlot::put_found`] since the last call. Before [`AlertSlot::take`], which lets the next
    /// notice through.
    pub fn take_found(&self) -> Option<Alert> {
        let mut held = self.held();
        let (word, n) = held.found.take()?;
        // Cut at the cap it may end in half a character.
        let line = String::from_utf8_lossy(&held.line[..n]);
        Some(Alert::Found {
            word: clean(&word),
            line: clean(line.trim_end_matches('\u{FFFD}')),
        })
    }

    /// What was found since the last call: a message, then a command that ended. Lets the next notice through.
    pub fn take(&self) -> [Option<Alert>; 2] {
        crate::notice::Pending::lower(&self.flag);
        let mut held = self.held();
        let text = held
            .message
            .take()
            .and_then(|(source, n)| message(source, &held.bytes[..n]));
        [text, held.command.take()]
    }

    fn now(&self) -> u64 {
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX / 2);
        FIRST + ms(QUIET_AFTER) + ms(self.base.elapsed())
    }

    /// Arms or cancels "tell me when it goes quiet". The first output after arming sends a notice.
    pub fn watch_quiet(&self, on: bool) {
        self.quiet
            .store(if on { ARMED } else { OFF }, Ordering::Release);
    }

    /// Output came. One relaxed load while it isn't armed.
    #[inline]
    pub(crate) fn output(&self) {
        if self.quiet.load(Ordering::Relaxed) != OFF {
            self.output_at(self.now());
        }
        if self.clocks.load(Ordering::Relaxed) {
            self.last_output.store(self.clock(), Ordering::Relaxed);
        }
    }

    /// For the two clocks: far from 0, so that a test can say "4 minutes ago" on a slot that is a second old.
    #[inline]
    fn clock(&self) -> u64 {
        self.now().saturating_add(1 << 40)
    }

    #[inline]
    pub(crate) fn input(&self) {
        if self.clocks.load(Ordering::Relaxed) {
            self.last_input.store(self.clock(), Ordering::Relaxed);
        }
    }

    /// Keeps the times of the last output and input from now on, both starting now, or stops.
    pub fn keep_clocks(&self, on: bool) {
        let now = self.clock();
        self.last_output.store(now, Ordering::Relaxed);
        self.last_input.store(now, Ordering::Relaxed);
        self.clocks.store(on, Ordering::Relaxed);
    }

    /// How long ago the last input and the last output were.
    pub fn since(&self) -> (Duration, Duration) {
        let now = self.clock();
        let ago =
            |t: &AtomicU64| Duration::from_millis(now.saturating_sub(t.load(Ordering::Relaxed)));
        (ago(&self.last_input), ago(&self.last_output))
    }

    /// Tests with a clock of their own: so long ago was the last input and the last output.
    #[doc(hidden)]
    pub fn since_for_tests(&self, input: Duration, output: Duration) {
        let at = |d: Duration| self.clock().saturating_sub(d.as_millis() as u64);
        self.last_input.store(at(input), Ordering::Relaxed);
        self.last_output.store(at(output), Ordering::Relaxed);
    }

    fn output_at(&self, now: u64) {
        let mut was = self.quiet.load(Ordering::Acquire);
        // Not a plain store: the user may cancel at this moment.
        while was != OFF {
            match self
                .quiet
                .compare_exchange_weak(was, now, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    if was == ARMED {
                        self.raise();
                    }
                    return;
                }
                Err(v) => was = v,
            }
        }
    }

    pub fn quiet(&self) -> Quiet {
        match self.quiet.load(Ordering::Acquire) {
            OFF => Quiet::Off,
            ARMED => Quiet::NoOutputYet,
            last => {
                let still = Duration::from_millis(self.now().saturating_sub(last));
                Quiet::In(QUIET_AFTER.saturating_sub(still))
            }
        }
    }

    /// Tests with a clock of their own: output came just now (`long_ago`: longer ago than it takes).
    #[doc(hidden)]
    pub fn output_for_tests(&self, long_ago: bool) {
        self.output_at(if long_ago { FIRST } else { self.now() });
    }

    /// Tests: a command of this length ended, as if the marks had said so.
    #[doc(hidden)]
    pub fn command_for_tests(&self, took: Duration, exit: Option<i32>) {
        self.put_command(Alert::CommandDone { took, exit });
    }

    #[doc(hidden)]
    pub fn message_for_tests(&self, source: Source, payload: &[u8]) {
        self.put_message(source, payload);
    }
}

/// One pane gets at most one system notification in this time.
pub const PANE_EVERY: Duration = Duration::from_secs(5);
/// All panes together get at most this many in a minute.
pub const PER_MINUTE: usize = 10;

/// Holds system notifications back: a program can send messages as fast as it likes.
#[derive(Debug, Default)]
pub struct Limiter {
    /// The notifications of the last minute: (pane, when), oldest first; never more than [`PER_MINUTE`].
    sent: Vec<(u64, Instant)>,
}

impl Limiter {
    /// Whether pane `pane` may show one now; if so it is counted.
    pub fn allow(&mut self, pane: u64, now: Instant) -> bool {
        let ago = |t: &Instant| now.saturating_duration_since(*t);
        self.sent.retain(|(_, t)| ago(t) < Duration::from_secs(60));
        if self.sent.len() >= PER_MINUTE
            || (self.sent.iter()).any(|(p, t)| *p == pane && ago(t) < PANE_EVERY)
        {
            return false;
        }
        self.sent.push((pane, now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::AtomicUsize;

    fn counted() -> (Arc<AtomicUsize>, AlertSlot) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let slot = AlertSlot::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        (wakes, slot)
    }

    /// Marks at given seconds; returns the alerts and how often the clock was read.
    fn marks(at: &[(u64, Mark)]) -> (Vec<Alert>, usize) {
        let base = Instant::now();
        let reads = Cell::new(0);
        let (mut w, slot) = (Watch::default(), AlertSlot::default());
        let mut out = Vec::new();
        for (s, m) in at {
            w.mark(*m, &slot, || {
                reads.set(reads.get() + 1);
                base + Duration::from_secs(*s)
            });
            out.extend(slot.take().into_iter().flatten());
        }
        (out, reads.get())
    }

    fn done(s: u64, exit: Option<i32>) -> Alert {
        Alert::CommandDone {
            took: Duration::from_secs(s),
            exit,
        }
    }

    use Mark::{CommandEnd as D, CommandStart as B, OutputStart as C, PromptStart as A};

    #[test]
    fn a_command_counts_from_its_output_to_its_end() {
        // Typing for a minute is not the command.
        let (got, reads) = marks(&[
            (0, A),
            (1, B),
            (60, C),
            (72, D(Some(0))),
            (72, A),
            (73, B),
            (80, C),
            (95, D(Some(2))),
        ]);
        assert_eq!(got, [done(12, Some(0)), done(15, Some(2))]);
        assert_eq!(reads, 4, "the clock is read at C and D only");
        assert_eq!(got[0].state(), State::Done);
        assert_eq!(got[1].state(), State::Failed);
        assert_eq!(done(9, None).state(), State::Done, "no code: only ended");
    }

    #[test]
    fn short_commands_and_ends_without_a_start_say_nothing() {
        let (got, reads) = marks(&[(0, C), (4, D(Some(1)))]);
        assert!(got.is_empty());
        assert_eq!(reads, 2);
        // Ctrl+C at the prompt, Enter on an empty line: D without C.
        assert!(marks(&[(0, A), (30, D(Some(130)))]).0.is_empty());
        // The second D of one command (a program printed a fake first one).
        assert_eq!(
            marks(&[(0, C), (20, D(Some(0))), (40, D(Some(1)))]).0,
            [done(20, Some(0))]
        );
        // A prompt came and the end was never told: a later D is not that command's.
        assert!(marks(&[(0, C), (20, A), (90, D(Some(0)))]).0.is_empty());
        // Several C of one command line: from the first.
        assert_eq!(
            marks(&[(0, C), (8, C), (11, D(Some(0)))]).0,
            [done(11, Some(0))]
        );
    }

    #[test]
    fn only_messages_are_messages() {
        let m = |s: Source, p: &str| {
            let (wakes, slot) = counted();
            slot.put_message(s, p.as_bytes());
            let got = slot.take()[0].clone();
            assert_eq!(wakes.load(Ordering::SeqCst), usize::from(got.is_some()));
            got.map(|a| match a {
                Alert::Message { title, body } => (title, body),
                a => panic!("{a:?}"),
            })
        };
        let some = |t: &str, b: &str| Some((t.to_string(), b.to_string()));
        assert_eq!(
            m(Source::Osc9, "Build finished"),
            some("", "Build finished")
        );
        // ConEmu: progress, working directory, wait for input, prompt.
        for p in ["4;1;50", "4;0", "9;C:\\", "5", "12", "1;500", ""] {
            assert_eq!(m(Source::Osc9, p), None, "{p}");
        }
        assert_eq!(m(Source::Osc9, "5 files"), some("", "5 files"));
        assert_eq!(m(Source::Osc9, "3x"), some("", "3x"));
        assert_eq!(
            m(Source::Osc777, "notify;Deploy;Approve; or not?"),
            some("Deploy", "Approve; or not?")
        );
        assert_eq!(m(Source::Osc777, "notify;Only this"), some("Only this", ""));
        for p in ["notify", "precmd", "preexec;ls", "container;push;x", ""] {
            assert_eq!(m(Source::Osc777, p), None, "{p}");
        }
    }

    #[test]
    fn a_message_is_cut_and_the_latest_one_wins() {
        let (wakes, slot) = counted();
        let long = "\u{e9}".repeat(MAX_MESSAGE);
        slot.put_message(Source::Osc9, long.as_bytes());
        slot.put_message(Source::Osc9, format!("x{long}").as_bytes());
        assert_eq!(wakes.load(Ordering::SeqCst), 1, "one notice until taken");
        let [Some(Alert::Message { body, .. }), None] = slot.take() else {
            panic!("a message");
        };
        assert!(
            body.starts_with('x') && !body.contains('\u{FFFD}'),
            "{body}"
        );
        assert_eq!(body.chars().count(), MAX_SHOWN);
        assert_eq!(slot.take(), [None, None]);
        slot.put_message(Source::Osc9, b"next");
        assert_eq!(wakes.load(Ordering::SeqCst), 2, "taken: tells again");
    }

    #[test]
    fn text_from_a_program_is_one_clean_line() {
        assert_eq!(clean("  a\r\n\tb \u{a0} c  "), "a b c");
        assert_eq!(clean("a\u{1b}[31mb\u{7}\u{9b}c"), "a [31mb c");
        assert_eq!(
            clean("root@\u{202e}dorp\u{2066}x\u{200b}\u{feff}y"),
            "root@dorpxy"
        );
        assert_eq!(clean("a\u{2028}b\u{2029}c"), "a b c");
        assert_eq!(clean("\u{e0041}\u{3164}\u{fdd0}\u{ad}"), "");
        let long = clean(&"w ".repeat(500));
        assert_eq!(long.chars().count(), MAX_SHOWN);
        assert!(long.ends_with('\u{2026}'), "{long}");
        let exact = "x".repeat(MAX_SHOWN);
        assert_eq!(clean(&exact), exact);
        assert_eq!(clean(&format!("{exact}y")).chars().count(), MAX_SHOWN);
        assert_eq!(one_line("Deploy", "Approve?"), "Deploy: Approve?");
        assert_eq!(one_line("", "Approve?"), "Approve?");
        assert_eq!(one_line("Deploy", ""), "Deploy");
        assert_eq!(one_line(&exact, &exact).chars().count(), MAX_SHOWN);
    }

    #[test]
    fn the_newest_fact_wins_but_a_bell_never_hides_a_message() {
        let msg = Alert::Message {
            title: String::new(),
            body: "Approve?".into(),
        };
        let failed = done(20, Some(1));
        assert!(State::Waiting > State::Failed && State::Failed > State::Done);
        assert!(failed.replaces(&msg) && msg.replaces(&failed));
        assert!(!Alert::Bell.replaces(&msg) && Alert::Bell.replaces(&failed));
        assert!(!Alert::Quiet.replaces(&msg) && !Alert::Quiet.replaces(&failed));
    }

    #[test]
    fn quiet_counts_from_the_last_output() {
        let (wakes, slot) = counted();
        slot.output();
        assert_eq!(slot.quiet(), Quiet::Off, "output alone arms nothing");
        slot.watch_quiet(true);
        assert_eq!(slot.quiet(), Quiet::NoOutputYet);
        slot.output();
        slot.output();
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "only the first output tells"
        );
        let Quiet::In(left) = slot.quiet() else {
            panic!("counting");
        };
        assert!(
            left > Duration::from_secs(10) && left <= QUIET_AFTER,
            "{left:?}"
        );
        slot.output_for_tests(true);
        assert_eq!(slot.quiet(), Quiet::In(Duration::ZERO));
        slot.watch_quiet(false);
        slot.output();
        assert_eq!(slot.quiet(), Quiet::Off, "cancelled stays cancelled");
    }

    #[test]
    fn notifications_are_limited_per_pane_and_in_all() {
        let base = Instant::now();
        let at = |ms: u64| base + Duration::from_millis(ms);
        let mut l = Limiter::default();
        assert!(l.allow(1, at(0)));
        assert!(!l.allow(1, at(4_999)));
        assert!(l.allow(2, at(4_999)), "another pane has its own");
        assert!(l.allow(1, at(5_000)));
        for pane in 3..10 {
            assert!(l.allow(pane, at(6_000)), "{pane}");
        }
        assert!(!l.allow(99, at(7_000)), "ten in a minute");
        assert!(!l.allow(99, at(59_999)));
        assert!(l.allow(99, at(60_000)), "the first one is a minute old");
        assert!(!l.allow(98, at(60_001)));
        assert!(l.sent.len() <= PER_MINUTE);
    }

    #[test]
    fn a_found_word_comes_with_its_line_cleaned_and_cut() {
        let (wakes, slot) = counted();
        assert_eq!(slot.take_found(), None);
        let word: Arc<str> = "bgp".into();
        slot.put_found(&word, "old");
        slot.put_found(&word, &format!("bgp\u{202e} \x07down {}", "é".repeat(400)));
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "one notice until it is taken"
        );
        let Some(Alert::Found { word, line }) = slot.take_found() else {
            panic!("nothing found");
        };
        assert!(word == "bgp" && line.starts_with("bgp down é"), "{line}");
        assert_eq!(line.chars().count(), MAX_SHOWN);
        assert_eq!((slot.take_found(), slot.take()), (None, [None, None]));
    }
}
