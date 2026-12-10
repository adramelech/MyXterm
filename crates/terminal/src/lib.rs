//! MyXterm terminal sessions.
//!
//! A [`Session`] owns one child process on a PTY ([`Session::spawn`]) or one byte stream such as a serial port or a
//! telnet socket ([`Session::spawn_stream`]), plus the VT engine that interprets its output. The UI never touches the
//! engine directly: it sends input/resize/scroll/selection requests and reads a [`Snapshot`] of the visible screen.
//! That boundary lets the interim engine (`alacritty_terminal`, ADR-0002) be replaced by our compact grid (ADR-0001)
//! without touching the UI.

// The PTY tap's one unsafe forwarding lives in its own crate (`myxterm-pty-tap`), so this crate forbids unsafe.
#![forbid(unsafe_code)]

pub mod export;
pub mod fd_limit;
mod feed;
mod filter;
pub mod links;
pub mod marks;
mod notice;
mod osc7;
pub mod osc_filter;
mod palette;
mod search;
mod stream;
mod tee;

pub use feed::Feeder;
pub use filter::{OutputFilter, RawWriter};
pub use links::{LinkAction, LinkTable, Why};
pub use marks::{ExitStatus, RowMark};
pub use notice::{ClipboardRequest, MAX_TITLE_CHARS, Notice, NoticeInbox, NoticeSet, Recv};
pub use osc7::{
    CwdSlot, MAX_OSC7_LEN, Osc7Scanner, Osc7Watcher, WorkingDir, parse_osc7, parse_osc7_into,
    same_host,
};
pub use palette::{Palette, contrast_ratio, relative_luminance};
pub use search::{
    FindStatus, GridPoint, MAX_MATCHES, MAX_QUERY_LEN, SearchError, SearchMatch, SearchOptions,
    SearchResults, build_pattern,
};
pub use stream::{INPUT_QUEUE, NoControl, READ_BUFFER, Stream, StreamControl, StreamSpec};
pub use tee::{InputLock, OutputSink};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Flags, Hyperlink};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use notice::{Pending, clip_title};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// What to run in the session. Arguments are passed as a vector, never through a shell (ENGINEERING_RULES §5).
#[derive(Debug, Clone, Default)]
pub struct Command {
    /// `None` = the user's login shell.
    pub program: Option<String>,
    pub args: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

/// Grid size in cells plus the cell size in pixels (some apps query it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl Size {
    fn window_size(self) -> WindowSize {
        WindowSize {
            num_lines: self.rows.max(1),
            num_cols: self.cols.max(2),
            cell_width: self.cell_width.max(1),
            cell_height: self.cell_height.max(1),
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        usize::from(self.rows.max(1))
    }
    fn screen_lines(&self) -> usize {
        usize::from(self.rows.max(1))
    }
    fn columns(&self) -> usize {
        usize::from(self.cols.max(2))
    }
}

type Notify = Arc<dyn Fn(Notice) + Send + Sync>;

/// Where the terminal's own replies (DSR, DA, …) go: the PTY event loop or a stream backend's input queue.
enum ReplySink {
    Pty(EventLoopSender),
    Stream(std::sync::mpsc::SyncSender<stream::Out>),
}

#[derive(Clone)]
struct Listener {
    notify: Notify,
    sender: Arc<OnceLock<ReplySink>>,
    /// Edge flags and latest-only slots behind the notices (damage, title, bell, clipboard).
    pending: Arc<Pending>,
    /// Set on every output wakeup; tells an active find that its match count may be stale.
    output: Arc<AtomicBool>,
    /// How the child exited (PTY sessions): "exit code 255", "killed by signal 9".
    exit: Arc<Mutex<Option<String>>>,
    /// While set, the terminal's own replies are dropped too ([`Session::input_lock`]).
    input_lock: InputLock,
    /// While a protocol owns the wire (ZMODEM), the terminal's own replies are dropped too.
    gate: Arc<filter::WireGate>,
}

/// "exit code N" or "killed by signal N" for a child's exit status.
fn describe_exit(status: std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("exit code {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("killed by signal {sig}");
        }
    }
    "exited".into()
}

impl Listener {
    /// The latest title wins; one notice until the UI takes it.
    fn title(&self, t: String) {
        let p = &self.pending;
        if Pending::put(&p.title_text, &p.title, t) {
            (self.notify)(Notice::Title)
        }
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => {
                self.output.store(true, Ordering::Relaxed);
                // Edge-triggered: one notice until the UI takes the damage, however many chunks arrive.
                if Pending::raise(&self.pending.damage) {
                    (self.notify)(Notice::Damage)
                }
            }
            Event::Title(t) => self.title(clip_title(t)),
            Event::ResetTitle => self.title(String::new()),
            Event::Bell => {
                if Pending::raise(&self.pending.bell) {
                    (self.notify)(Notice::Bell)
                }
            }
            Event::ChildExit(status) => {
                if let Ok(mut e) = self.exit.lock() {
                    *e = Some(describe_exit(status));
                }
                (self.notify)(Notice::Exited)
            }
            Event::Exit => (self.notify)(Notice::Exited),
            // Replies the terminal must send back to the application (DSR, DA, …).
            Event::PtyWrite(t) if tee::locked(&self.input_lock) || self.gate.blocks(t.len()) => {}
            Event::PtyWrite(text) => match self.sender.get() {
                Some(ReplySink::Pty(s)) => {
                    let _ = s.send(Msg::Input(Cow::Owned(text.into_bytes())));
                }
                Some(ReplySink::Stream(s)) => {
                    let _ = s.try_send(stream::Out::Bytes(Cow::Owned(text.into_bytes())));
                }
                None => {}
            },
            // OSC 52 clipboard *writes* from remote programs are held for the UI to confirm; they're never applied silently.
            // Its own notice, not tied to drawing: a tab that isn't shown still has its request judged when it arrives.
            Event::ClipboardStore(_, text) => {
                let p = &self.pending;
                let request = ClipboardRequest {
                    text,
                    at: Instant::now(),
                };
                if Pending::put(&p.clipboard_request, &p.clipboard, request) {
                    (self.notify)(Notice::Clipboard)
                }
            }
            // OSC 52 *reads*, colour queries and size queries are deliberately not answered (REG-014: no data leaks to remote output).
            _ => {}
        }
    }
}

/// One styled run of text on a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// Length in UTF-8 bytes of the line's `text`.
    pub len: usize,
    pub fg: u32,
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub selected: bool,
    /// The cells carry an OSC 8 hyperlink (TERM-008).
    pub link: bool,
    /// They belong to the link under the pointer or keyboard focus ([`Session::set_link_hover`]).
    pub link_hover: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapshotLine {
    pub text: String,
    pub runs: Vec<Run>,
    /// OSC 133 marks on this row (TERM-010): prompt row, recorded exit status.
    pub mark: RowMark,
}

/// Identifies one OSC 8 link (same `id` + target = same link) for hover highlighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkKey(Hyperlink);

/// The OSC 8 link under a cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHit {
    pub key: LinkKey,
    /// The real target, validated again (never the text on screen).
    pub uri: String,
    /// The text the link is drawn under on that row (for the "text names another host" check).
    pub text: String,
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub visible: bool,
}

/// Everything the UI needs to draw one frame of one terminal.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub lines: Vec<SnapshotLine>,
    pub cursor: Option<Cursor>,
    pub cols: u16,
    pub rows: u16,
    /// Lines scrolled back from the live bottom (0 = live).
    pub display_offset: usize,
    pub history: usize,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub alt_screen: bool,
}

/// See [`Session::capture_source`].
#[derive(Clone)]
pub struct CaptureSource(Arc<FairMutex<Term<Listener>>>);

impl CaptureSource {
    /// Copies the scrollback or the visible screen (see [`export::capture`]).
    pub fn capture(&self, scope: export::Scope, palette: &Palette) -> export::Capture {
        export::capture(&self.0, scope, palette)
    }
}

/// Feeds the PTY tap's chunks to the output filter (in-band transfers, XFER-101) first, on the raw bytes; what it
/// leaves goes to the output tee (session logging) and the OSC 7 watcher, then (unless the legacy switch is set) is
/// parsed through the [`Feeder`] (OSC filter + parser, TERM-008 / TERM-010). While a transfer runs neither the tee nor
/// the OSC filter nor any parser sees its protocol bytes; when it ends they resume with the bytes after it.
#[cfg(unix)]
struct PtyObserver {
    filter: filter::FilterReader,
    osc7: Osc7Watcher,
    tee: tee::TeeReader,
    feed: Option<PtyFeed>,
    /// Reports the end of the session when an observer panics.
    listener: Listener,
    /// The output tee or the OSC 7 watcher panicked (a bug): this session was reported as ended and its output is
    /// discarded from then on. A session log that silently stopped would be worse than a tab that says it ended.
    dead: bool,
}

/// The tap's parsing side: our filter + parser on alacritty's terminal (design review OSC8_OSC133_R1 P2).
#[cfg(unix)]
struct PtyFeed {
    feeder: Arc<Mutex<Feeder>>,
    term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
    /// A panic in the feeder (a bug) hands parsing back to alacritty for the rest of the session: one tab may show
    /// garbage, none crashes.
    broken: bool,
}

#[cfg(unix)]
impl myxterm_pty_tap::Observer for PtyObserver {
    fn observe(&mut self, bytes: &mut [u8]) -> myxterm_pty_tap::Verdict {
        use myxterm_pty_tap::Verdict;
        let keep = self.filter.filter(bytes);
        if keep == 0 {
            return Verdict::Taken;
        }
        if self.dead {
            return Verdict::Taken;
        }
        let rest = &bytes[..keep];
        // This runs on the session's own I/O thread: a panic here must end this session visibly, not kill the
        // thread and leave a tab that looks alive.
        let observed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.tee.observe(rest);
            self.osc7.observe(rest);
        }));
        if observed.is_err() {
            self.dead = true;
            if let Ok(mut e) = self.listener.exit.lock() {
                *e = Some(stream::ENGINE_ERROR.to_string());
            }
            self.listener.send_event(Event::Exit);
            return Verdict::Taken;
        }
        let Some(f) = self.feed.as_mut().filter(|f| !f.broken) else {
            return Verdict::Pass(keep);
        };
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut feeder = f.feeder.lock().unwrap_or_else(|e| e.into_inner());
            // Data lock only: alacritty holds this thread's lease (see myxterm-pty-tap).
            let mut t = f.term.lock_unfair();
            // A synchronized update left open past its deadline is applied before more output goes in. The UI's
            // timer does this for a pane it draws; a pane nobody draws gets one output notice and no timer, and
            // its update must not wait (and hold up to vte's 2 MiB) until the pane is shown.
            feeder.flush_sync(&mut *t, false);
            feeder.feed(&mut *t, rest);
        }));
        if ok.is_err() {
            f.broken = true;
        }
        Verdict::Parsed
    }

    fn consumed(&mut self) {
        // One redraw wake-up per read call, after the terminal lock is released (also when everything went into a
        // synchronized update: the UI then arms the flush timer, see `Session::sync_deadline`).
        if let Some(f) = &self.feed {
            f.listener.send_event(Event::Wakeup);
        }
    }
}

/// Set `MYXTERM_PTY_PARSER=alacritty` to let alacritty parse local PTY output again (no OSC 8 filter, no OSC 133
/// marks): the fallback switch for one release (design review OSC8_OSC133_R1 S10).
#[cfg(unix)]
fn own_pty_parser() -> bool {
    std::env::var_os("MYXTERM_PTY_PARSER").is_none_or(|v| v != "alacritty")
}

/// The PTY as the event loop sees it: on Unix wrapped so OSC 7 reports and the output tee see every chunk
/// (`myxterm-pty-tap`).
#[cfg(unix)]
type LoopPty = myxterm_pty_tap::TapPty<PtyObserver>;
#[cfg(not(unix))]
type LoopPty = tty::Pty;

type PtyThread = std::thread::JoinHandle<(
    EventLoop<LoopPty, Listener>,
    alacritty_terminal::event_loop::State,
)>;

/// The session's I/O: alacritty's PTY event loop, or a stream backend's reader/writer threads.
enum Io {
    Pty {
        sender: EventLoopSender,
        /// The event loop's thread. It hands the PTY back when it ends, so the PTY (and the hang-up of the child) is
        /// dropped only once this handle is gone too: [`Session::shut_down`] lets go of it.
        io: Mutex<Option<PtyThread>>,
    },
    Stream(stream::Handle),
}

pub struct Session {
    term: Arc<FairMutex<Term<Listener>>>,
    io: Io,
    size: Size,
    /// Edge flags and latest-only slots behind the notices; shared with the listener.
    pending: Arc<Pending>,
    /// Find-bar search state (TERM-006). Lock order: `term`, then `find`.
    find: Mutex<Option<search::Find>>,
    output_since_find: Arc<AtomicBool>,
    /// Latest OSC 7 report (TERM-011); stays empty for stream sessions and on Windows.
    cwd: Arc<CwdSlot>,
    /// The child's exit status, once it exited (PTY sessions).
    exit: Arc<Mutex<Option<String>>>,
    /// Received-output observer mailbox (TERM-014); `None` where output can't be observed (Windows PTY).
    tee: Option<Arc<tee::Tee>>,
    input_lock: InputLock,
    /// The PTY child's process id (PTY sessions on Unix).
    child_pid: Option<u32>,
    /// Output filter mailbox (in-band transfers, XFER-101); `None` where output can't be filtered (Windows PTY).
    filter: Option<Arc<filter::FilterSlot>>,
    gate: Arc<filter::WireGate>,
    /// The PTY tap's feeder (local PTYs on Unix), for flushing a synchronized update from the UI.
    feeder: Option<Arc<Mutex<Feeder>>>,
    /// OSC 8 targets behind the filter's handles; `None` where output isn't filtered (Windows local shells).
    links: Option<Arc<LinkTable>>,
    /// The link under the pointer / keyboard focus, drawn underlined.
    hover: Mutex<Option<LinkKey>>,
}

/// Lines of scrollback per session for the interim engine. `alacritty_terminal` stores ~24 bytes × columns per line,
/// so 10k lines ≈ 28 MiB at 120 columns: over the 25 MB per-100k-line budget by design; ADR-0001's grid fixes it.
pub const SCROLLBACK_LINES: usize = 10_000;

impl Session {
    /// Starts `cmd` on a new PTY. `notify` is called from the I/O thread.
    pub fn spawn(
        cmd: &Command,
        size: Size,
        notify: impl Fn(Notice) + Send + Sync + 'static,
    ) -> std::io::Result<Session> {
        Session::spawn_seeded(cmd, size, &[], notify)
    }

    /// [`Session::spawn`] with `prelude` drawn into the new terminal before any of the child's output (the earlier
    /// session's transcript after a reconnect, see [`reconnect_prelude`]). The prelude is parsed locally and never
    /// sent to the child.
    pub fn spawn_seeded(
        cmd: &Command,
        size: Size,
        prelude: &[u8],
        notify: impl Fn(Notice) + Send + Sync + 'static,
    ) -> std::io::Result<Session> {
        let notify: Notify = Arc::new(notify);
        let sender_cell = Arc::new(OnceLock::new());
        let pending = Arc::new(Pending::default());
        let output_since_find = Arc::new(AtomicBool::new(false));
        let exit = Arc::new(Mutex::new(None));
        let input_lock = InputLock::default();
        let gate = Arc::new(filter::WireGate::default());
        let listener = Listener {
            notify,
            sender: sender_cell.clone(),
            pending: pending.clone(),
            output: output_since_find.clone(),
            exit: exit.clone(),
            input_lock: input_lock.clone(),
            gate: gate.clone(),
        };

        let mut env: HashMap<String, String> = cmd.env.iter().cloned().collect();
        env.entry("TERM".into())
            .or_insert_with(|| "xterm-256color".into());
        env.entry("COLORTERM".into())
            .or_insert_with(|| "truecolor".into());
        env.entry("TERM_PROGRAM".into())
            .or_insert_with(|| "MyXterm".into());
        env.entry("TERM_PROGRAM_VERSION".into())
            .or_insert_with(|| env!("CARGO_PKG_VERSION").into());
        // A Bitwarden session key in MyXterm's launch environment is never inherited by shells or ssh (VAULT-102
        // F10; the PTY layer can only override, so it is blanked). Same list as myxterm_vault::external::CHILD_ENV_BLANK.
        env.insert("BW_SESSION".into(), String::new());
        let options = tty::Options {
            shell: cmd
                .program
                .as_ref()
                .map(|p| tty::Shell::new(p.clone(), cmd.args.clone())),
            working_directory: cmd.working_directory.clone(),
            drain_on_exit: true,
            env,
            #[cfg(target_os = "windows")]
            escape_args: true,
        };
        let pty = tty::new(&options, size.window_size(), 0)?;
        #[cfg(unix)]
        let child_pid = Some(pty.child().id());
        #[cfg(not(unix))]
        let child_pid = None;
        let config = Config {
            scrolling_history: SCROLLBACK_LINES,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));
        // Before the event loop starts: the child's first output lands after the prelude.
        seed(&term, prelude);
        let cwd = CwdSlot::new();
        #[cfg(unix)]
        let tee = Arc::new(tee::Tee::default());
        #[cfg(unix)]
        let filter_slot = Arc::new(filter::FilterSlot::default());
        #[cfg(unix)]
        let (feeder, links) = if own_pty_parser() {
            let links = Arc::new(LinkTable::new());
            (
                Some(Arc::new(Mutex::new(Feeder::new(links.clone())))),
                Some(links),
            )
        } else {
            (None, None)
        };
        #[cfg(not(unix))]
        let (feeder, links): (Option<Arc<Mutex<Feeder>>>, Option<Arc<LinkTable>>) = (None, None);
        #[cfg(unix)]
        let pty = {
            let notify = listener.notify.clone();
            let watcher = Osc7Watcher::new(cwd.clone(), Arc::new(move || notify(Notice::Cwd)));
            let observer = PtyObserver {
                filter: filter::FilterReader::new(filter_slot.clone()),
                osc7: watcher,
                tee: tee::TeeReader::new(tee.clone()),
                feed: feeder.clone().map(|feeder| PtyFeed {
                    feeder,
                    term: term.clone(),
                    listener: listener.clone(),
                    broken: false,
                }),
                listener: listener.clone(),
                dead: false,
            };
            myxterm_pty_tap::TapPty::new(pty, observer)?
        };
        // Windows: the ConPTY reader can't be wrapped (see myxterm-pty-tap), so its output can't be observed yet.
        #[cfg(unix)]
        let (tee, filter_slot) = (Some(tee), Some(filter_slot));
        #[cfg(not(unix))]
        let (tee, filter_slot) = (None, None);
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let sender = event_loop.channel();
        let _ = sender_cell.set(ReplySink::Pty(sender.clone()));
        let io = event_loop.spawn();
        Ok(Session {
            term,
            io: Io::Pty {
                sender,
                io: Mutex::new(Some(io)),
            },
            size,
            pending,
            find: Mutex::new(None),
            output_since_find,
            cwd,
            exit,
            tee,
            input_lock,
            child_pid,
            filter: filter_slot,
            gate,
            feeder,
            links,
            hover: Mutex::new(None),
        })
    }

    /// Starts a session on a byte stream (serial port, telnet, …). `spec.connect` runs on the session's own I/O
    /// thread, so this returns at once and never blocks the caller; until the stream is open, input is queued
    /// (bounded). A failed connect shows the error in the terminal and reports [`Notice::Exited`].
    pub fn spawn_stream(
        spec: StreamSpec,
        size: Size,
        notify: impl Fn(Notice) + Send + Sync + 'static,
    ) -> std::io::Result<Session> {
        Session::spawn_stream_seeded(spec, size, &[], notify)
    }

    /// [`Session::spawn_stream`] with `prelude` drawn first (see [`Session::spawn_seeded`]).
    pub fn spawn_stream_seeded(
        spec: StreamSpec,
        size: Size,
        prelude: &[u8],
        notify: impl Fn(Notice) + Send + Sync + 'static,
    ) -> std::io::Result<Session> {
        let notify: Notify = Arc::new(notify);
        let sender_cell = Arc::new(OnceLock::new());
        let pending = Arc::new(Pending::default());
        let output_since_find = Arc::new(AtomicBool::new(false));
        let exit = Arc::new(Mutex::new(None));
        let input_lock = InputLock::default();
        let gate = Arc::new(filter::WireGate::default());
        let listener = Listener {
            notify,
            sender: sender_cell.clone(),
            pending: pending.clone(),
            output: output_since_find.clone(),
            exit: exit.clone(),
            input_lock: input_lock.clone(),
            gate: gate.clone(),
        };
        let config = Config {
            scrolling_history: SCROLLBACK_LINES,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));
        // Before the stream threads start (they connect first, so the remote's output always comes after it).
        seed(&term, prelude);
        let (tx, rx) = std::sync::mpsc::sync_channel(INPUT_QUEUE);
        let _ = sender_cell.set(ReplySink::Stream(tx.clone()));
        let tee = Arc::new(tee::Tee::default());
        let reader_tee = tee::TeeReader::new(tee.clone());
        let filter_slot = Arc::new(filter::FilterSlot::default());
        let reader_filter = filter::FilterReader::new(filter_slot.clone());
        let links = Arc::new(LinkTable::new());
        let handle = stream::start(
            spec,
            term.clone(),
            listener,
            size,
            tx,
            rx,
            stream::OutputSide {
                filter: reader_filter,
                tee: reader_tee,
                links: links.clone(),
            },
        )?;
        Ok(Session {
            term,
            io: Io::Stream(handle),
            size,
            pending,
            find: Mutex::new(None),
            output_since_find,
            cwd: CwdSlot::new(),
            exit,
            tee: Some(tee),
            input_lock,
            child_pid: None,
            filter: Some(filter_slot),
            gate,
            feeder: None,
            links: Some(links),
            hover: Mutex::new(None),
        })
    }

    /// Writes user input (keystrokes, paste) to the child or stream. Dropped while the input lock is set.
    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if tee::locked(&self.input_lock) {
            return;
        }
        let bytes = bytes.into();
        if self.gate.blocks(bytes.len()) {
            return;
        }
        match &self.io {
            Io::Pty { sender, .. } => {
                let _ = sender.send(Msg::Input(bytes));
            }
            Io::Stream(h) => h.write(bytes),
        }
    }

    /// Installs (or with `None` removes) the filter in front of the parser (in-band file transfers, XFER-101). Applies
    /// from the next received chunk; never waits for the I/O thread. `Unsupported` where output can't be filtered
    /// (local shells on Windows).
    pub fn set_output_filter(&self, filter: Option<Box<dyn OutputFilter>>) -> std::io::Result<()> {
        match &self.filter {
            Some(f) => {
                f.set(filter);
                Ok(())
            }
            None => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "output of local shells can't be filtered on this platform yet",
            )),
        }
    }

    /// Whether [`Session::set_output_filter`] works for this session.
    pub fn can_filter_output(&self) -> bool {
        self.filter.is_some()
    }

    /// A writer for protocol bytes that bypasses [`RawWriter::own_wire`] (but not the input lock).
    pub fn raw_writer(&self) -> RawWriter {
        let sink = match &self.io {
            Io::Pty { sender, .. } => filter::RawSink::Pty(sender.clone()),
            Io::Stream(h) => filter::RawSink::Stream(h.sender()),
        };
        RawWriter {
            sink: Arc::new(sink),
            gate: self.gate.clone(),
            input_lock: self.input_lock.clone(),
        }
    }

    /// Bytes of input dropped because a protocol owned the wire.
    pub fn dropped_while_transferring(&self) -> u64 {
        self.gate.dropped()
    }

    /// Installs (or with `None` removes) the observer of received output (session logging, TERM-014). It sees each
    /// chunk the VT parser gets from the next chunk on; locally drawn status lines are not passed on. Never waits
    /// for the I/O thread. `Unsupported` where output can't be observed yet (local shells on Windows).
    pub fn set_output_sink(&self, sink: Option<OutputSink>) -> std::io::Result<()> {
        match &self.tee {
            Some(t) => {
                t.set(sink);
                Ok(())
            }
            None => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "output of local shells can't be logged on this platform yet",
            )),
        }
    }

    /// Whether [`Session::set_output_sink`] works for this session.
    pub fn can_observe_output(&self) -> bool {
        self.tee.is_some()
    }

    /// The session's input lock: while set, nothing reaches the child or stream (typed input, pastes and the
    /// terminal's own replies alike).
    pub fn input_lock(&self) -> InputLock {
        self.input_lock.clone()
    }

    /// The OSC 7 report that arrived since the last call, if any (after a [`Notice::Cwd`]).
    pub fn take_cwd(&self) -> Option<WorkingDir> {
        self.cwd.take()
    }

    /// Whether this session runs on a byte stream rather than a PTY.
    pub fn is_stream(&self) -> bool {
        matches!(self.io, Io::Stream(_))
    }

    /// Sends a serial BREAK of `duration` after any input already queued. Returns at once; fails on PTY sessions,
    /// on transports without BREAK (reported when the writer runs it) and when the session is closed.
    pub fn send_break(&self, duration: Duration) -> std::io::Result<()> {
        if self.gate.blocks(0) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ResourceBusy,
                "a file transfer is using the connection",
            ));
        }
        match &self.io {
            Io::Pty { .. } => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "BREAK is only available on serial sessions",
            )),
            Io::Stream(h) => h.send_break(duration),
        }
    }

    /// Why the session ended: for a stream, the connect error, device unplugged or closed by the remote end; for a
    /// PTY, the child's exit status ("exit code 255"). `None` while it runs.
    pub fn exit_reason(&self) -> Option<String> {
        match &self.io {
            Io::Pty { .. } => self.exit.lock().ok().and_then(|e| e.clone()),
            Io::Stream(h) => h.exit_reason(),
        }
    }

    /// Plain text of the scrollback and screen (soft-wrapped lines joined), for carrying into a reconnected
    /// session ([`reconnect_prelude`]). Colours and attributes are not kept. On the alternate screen (vim, less)
    /// this is that screen only. Bounded by [`SCROLLBACK_LINES`].
    pub fn transcript(&self) -> String {
        let t = self.term.lock();
        let history = i32::try_from(t.grid().history_size()).unwrap_or(i32::MAX);
        let bottom = i32::try_from(t.screen_lines()).unwrap_or(1) - 1;
        marks::strip(t.bounds_to_string(
            Point::new(Line(-history), Column(0)),
            Point::new(Line(bottom), t.last_column()),
        ))
    }

    /// A handle that copies this terminal's rows from any thread ("Save output to file…"); it keeps the terminal
    /// state alive, not the session.
    pub fn capture_source(&self) -> CaptureSource {
        CaptureSource(self.term.clone())
    }

    /// Bytes of input dropped because a stalled stream let the input queue fill (always 0 for PTY sessions).
    pub fn dropped_input(&self) -> u64 {
        match &self.io {
            Io::Pty { .. } => 0,
            Io::Stream(h) => h.dropped(),
        }
    }

    /// Pastes text, honouring bracketed-paste mode; the paste guard (TERM-009) runs in the UI before this.
    pub fn paste(&self, text: &str) {
        self.paste_with_readline_redraw(text, false);
    }

    /// With the Bash compatibility option, ask Readline to redisplay after inserting the text.
    pub fn paste_with_readline_redraw(&self, text: &str, redraw: bool) {
        let mode = *self.term.lock().mode();
        self.write(paste_bytes(text, mode, redraw));
    }

    pub fn resize(&mut self, size: Size) {
        if size == self.size || size.cols < 2 || size.rows < 1 {
            return;
        }
        self.size = size;
        {
            let mut t = self.term.lock();
            t.resize(size);
            feed::drop_blank_history(&mut t);
        }
        // Reflow moves every cell: an active find recounts on its next step.
        self.output_since_find.store(true, Ordering::Relaxed);
        match &self.io {
            Io::Pty { sender, .. } => {
                let _ = sender.send(Msg::Resize(size.window_size()));
            }
            Io::Stream(h) => h.resize(size),
        }
    }

    /// The PTY child's process id (`None` for stream sessions and on Windows).
    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// Scrolls the viewport; positive = up into history.
    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_bottom(&self) {
        self.term.lock().scroll_display(Scroll::Bottom);
    }

    /// The view's place in the scrollback: (lines scrolled back from the live bottom, lines of history). Cheaper
    /// than a snapshot; the offset never exceeds the history.
    pub fn scroll_position(&self) -> (usize, usize) {
        let mut t = self.term.lock();
        feed::drop_blank_history(&mut t);
        let history = t.grid().history_size();
        (t.grid().display_offset().min(history), history)
    }

    /// Scrolls the view to `offset` lines back from the live bottom (clamped to the history).
    pub fn scroll_to_offset(&self, offset: usize) {
        let mut t = self.term.lock();
        feed::clamp_display_offset(&mut t);
        let history = t.grid().history_size();
        let now = t.grid().display_offset();
        let to = offset.min(history);
        let delta = i32::try_from(to).unwrap_or(i32::MAX) - i32::try_from(now).unwrap_or(i32::MAX);
        if delta != 0 {
            t.scroll_display(Scroll::Delta(delta));
        }
    }

    pub fn clear_scrollback(&self) {
        let mut t = self.term.lock();
        t.grid_mut().clear_history();
        t.scroll_display(Scroll::Bottom);
        drop(t);
        self.output_since_find.store(true, Ordering::Relaxed);
        if let Some(f) = self.find.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            f.current = None;
        }
    }

    /// Starts a selection at a viewport cell (row 0 = top of the visible screen).
    pub fn selection_start(&self, col: u16, row: u16, kind: SelectKind) {
        let mut t = self.term.lock();
        let p = viewport_point(&t, col, row);
        let ty = match kind {
            SelectKind::Simple => SelectionType::Simple,
            SelectKind::Word => SelectionType::Semantic,
            SelectKind::Line => SelectionType::Lines,
            SelectKind::Block => SelectionType::Block,
        };
        t.selection = Some(Selection::new(ty, p, Side::Left));
    }

    pub fn selection_update(&self, col: u16, row: u16) {
        let mut t = self.term.lock();
        let p = viewport_point(&t, col, row);
        if let Some(sel) = t.selection.as_mut() {
            sel.update(p, Side::Right);
        }
    }

    pub fn selection_clear(&self) {
        self.term.lock().selection = None;
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term
            .lock()
            .selection_to_string()
            .map(marks::strip)
            .filter(|s| !s.is_empty())
    }

    /// What a remote program asked to put on the clipboard (OSC 52) and when, if anything (after a
    /// [`Notice::Clipboard`]); the UI decides whether to apply it. Only the latest request is kept. Re-arms the notice.
    pub fn take_clipboard_request(&self) -> Option<ClipboardRequest> {
        Pending::take(&self.pending.clipboard_request, &self.pending.clipboard)
    }

    /// Whether output arrived since the last call; re-arms [`Notice::Damage`]. The UI calls this right before it
    /// reads the screen for a frame (never after: output in between would then be neither drawn nor announced). So
    /// a tab that isn't drawn wakes the UI once for all its output, and a drawn one at most once per frame.
    pub fn take_damage(&self) -> bool {
        Pending::lower(&self.pending.damage)
    }

    /// The latest window title since the last call (after a [`Notice::Title`]), at most [`MAX_TITLE_CHARS`]
    /// characters; empty = back to the default. Re-arms the notice.
    pub fn take_title(&self) -> Option<String> {
        Pending::take(&self.pending.title_text, &self.pending.title)
    }

    /// Whether a BEL arrived since the last call (after a [`Notice::Bell`]). Re-arms the notice.
    pub fn take_bell(&self) -> bool {
        Pending::lower(&self.pending.bell)
    }

    /// Visible screen as styled lines, resolved against `palette`. While a find is active, its matches near the view are
    /// painted with `palette.search_match` and the current one with `palette.search_current` (selection wins over both).
    pub fn snapshot(&self, palette: &Palette) -> Snapshot {
        let mut t = self.term.lock();
        feed::clamp_display_offset(&mut t);
        feed::drop_blank_history(&mut t);
        let mut find_slot = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let find = find_slot.as_mut().map(|f| {
            f.refresh_visible(&t);
            &*f
        });
        let (visible, current) = match find {
            Some(f) => (f.visible.as_slice(), f.current.as_ref()),
            None => (&[][..], None),
        };
        let mut match_idx = 0usize;
        let hover = self.hover.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let content = t.renderable_content();
        let cols = t.columns();
        let rows = t.screen_lines();
        let display_offset = content.display_offset;
        let selection = content.selection;
        let mut lines: Vec<SnapshotLine> = (0..rows).map(|_| SnapshotLine::default()).collect();
        for indexed in content.display_iter {
            let Some(vp) =
                alacritty_terminal::term::point_to_viewport(display_offset, indexed.point)
            else {
                continue;
            };
            let cell = indexed.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let Some(line) = lines.get_mut(vp.line) else {
                continue;
            };
            let selected = selection.is_some_and(|s| s.contains(indexed.point));
            let inverse = cell.flags.contains(Flags::INVERSE);
            let mut fg = palette.resolve(
                cell.fg,
                content.colors,
                true,
                cell.flags.contains(Flags::BOLD),
            );
            let mut bg = palette.resolve_bg(cell.bg, content.colors);
            if inverse {
                let b = bg.unwrap_or(palette.background);
                bg = Some(fg);
                fg = b;
            }
            if cell.flags.contains(Flags::DIM) {
                fg = palette::dim(fg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg.unwrap_or(palette.background);
            }
            if !selected {
                match search_highlight(visible, current, indexed.point, &mut match_idx) {
                    Highlight::None => {}
                    Highlight::Match => bg = Some(palette.search_match),
                    Highlight::Current => {
                        bg = Some(palette.search_current);
                        fg = palette.search_current_text;
                    }
                }
            }
            let ch = if cell.c == '\0' { ' ' } else { cell.c };
            let start = line.text.len();
            line.text.push(ch);
            if let Some(extra) = cell.zerowidth() {
                if indexed.point.column.0 == 0 {
                    line.mark = marks::cell_mark(cell);
                }
                // Mark sentinels are never drawn (TERM-010).
                for z in extra.iter().filter(|z| !marks::is_sentinel(**z)) {
                    line.text.push(*z);
                }
            }
            let link = cell.hyperlink();
            let link_hover = match (&link, &hover) {
                (Some(l), Some(h)) => *l == h.0,
                _ => false,
            };
            let len = line.text.len() - start;
            let run = Run {
                len,
                fg,
                bg,
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                selected,
                link: link.is_some(),
                link_hover,
            };
            match line.runs.last_mut() {
                Some(last)
                    if last.fg == run.fg
                        && last.bg == run.bg
                        && last.bold == run.bold
                        && last.italic == run.italic
                        && last.underline == run.underline
                        && last.selected == run.selected
                        && last.link == run.link
                        && last.link_hover == run.link_hover =>
                {
                    last.len += run.len
                }
                _ => line.runs.push(run),
            }
        }
        let mode = content.mode;
        let cursor_point = content.cursor.point;
        let cursor =
            alacritty_terminal::term::point_to_viewport(display_offset, cursor_point).map(|p| {
                Cursor {
                    col: u16::try_from(p.column.0).unwrap_or(u16::MAX),
                    row: u16::try_from(p.line).unwrap_or(u16::MAX),
                    visible: mode.contains(TermMode::SHOW_CURSOR),
                }
            });
        Snapshot {
            lines,
            cursor,
            cols: u16::try_from(cols).unwrap_or(u16::MAX),
            rows: u16::try_from(rows).unwrap_or(u16::MAX),
            display_offset,
            history: t.grid().history_size(),
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
        }
    }

    /// Scrolls the view so the previous (`older`) or next OSC 133 prompt row is at the top (TERM-010). Returns
    /// whether the view moved.
    pub fn jump_prompt(&self, older: bool) -> bool {
        marks::jump(&mut *self.term.lock(), older)
    }

    /// The output of the last command with OSC 133 marks, as plain text (TERM-010).
    pub fn last_command_output(&self) -> Option<String> {
        marks::last_output(&*self.term.lock())
    }

    /// The OSC 8 link at a viewport cell, its target resolved and validated again (TERM-008). `None` for no link,
    /// an evicted target, or one that fails validation.
    pub fn link_at(&self, col: u16, row: u16) -> Option<LinkHit> {
        let t = self.term.lock();
        let p = viewport_point(&t, col, row);
        let link = t.grid()[p.line][p.column].hyperlink()?;
        let line = &t.grid()[p.line];
        let cols = t.columns();
        let same = |c: usize| line[Column(c)].hyperlink().as_ref() == Some(&link);
        let mut start = p.column.0;
        while start > 0 && same(start - 1) {
            start -= 1;
        }
        let mut end = p.column.0;
        while end + 1 < cols && same(end + 1) {
            end += 1;
        }
        let text = marks::strip((start..=end).map(|c| line[Column(c)].c).collect());
        drop(t);
        let uri = links::resolve(link.uri(), self.links.as_deref())?;
        Some(LinkHit {
            key: LinkKey(link),
            uri,
            text,
            row,
            start_col: u16::try_from(start).unwrap_or(u16::MAX),
            end_col: u16::try_from(end).unwrap_or(u16::MAX),
        })
    }

    /// Every resolvable OSC 8 link on the visible screen, in reading order, one entry per run of cells (keyboard
    /// access to links, TERM-008 acceptance 1). One pass under one lock; bounded by the screen size.
    pub fn visible_links(&self) -> Vec<LinkHit> {
        let mut runs = Vec::new();
        {
            let t = self.term.lock();
            let (rows, cols) = (t.screen_lines(), t.columns());
            for row in 0..rows {
                let p = viewport_point(&t, 0, u16::try_from(row).unwrap_or(u16::MAX));
                let line = &t.grid()[p.line];
                let mut col = 0usize;
                while col < cols {
                    let Some(link) = line[Column(col)].hyperlink() else {
                        col += 1;
                        continue;
                    };
                    let start = col;
                    let mut text = String::new();
                    while col < cols && line[Column(col)].hyperlink().as_ref() == Some(&link) {
                        text.push(line[Column(col)].c);
                        col += 1;
                    }
                    runs.push((row, start, col - 1, link, text));
                }
            }
        }
        runs.into_iter()
            .filter_map(|(row, start, end, link, text)| {
                let uri = links::resolve(link.uri(), self.links.as_deref())?;
                Some(LinkHit {
                    key: LinkKey(link),
                    uri,
                    text: marks::strip(text),
                    row: u16::try_from(row).unwrap_or(u16::MAX),
                    start_col: u16::try_from(start).unwrap_or(u16::MAX),
                    end_col: u16::try_from(end).unwrap_or(u16::MAX),
                })
            })
            .collect()
    }

    /// Underlines the cells of `key`'s link (pointer hover or keyboard focus); `None` clears it.
    pub fn set_link_hover(&self, key: Option<LinkKey>) {
        *self.hover.lock().unwrap_or_else(|e| e.into_inner()) = key;
    }

    /// When an open synchronized update (DEC 2026) in a local PTY session must be flushed: the UI arms a one-shot
    /// timer for it and calls [`Session::flush_sync`] (stream sessions flush on their own reader thread).
    pub fn sync_deadline(&self) -> Option<std::time::Instant> {
        let f = self.feeder.as_ref()?;
        f.lock().unwrap_or_else(|e| e.into_inner()).sync_deadline()
    }

    /// Applies a synchronized update whose deadline passed. Returns whether the screen changed.
    pub fn flush_sync(&self) -> bool {
        let Some(f) = &self.feeder else {
            return false;
        };
        // Lock order feeder → terminal data lock, as on the PTY thread; `lock_unfair` so the PTY thread's lease can't
        // make the two wait on each other.
        let mut feeder = f.lock().unwrap_or_else(|e| e.into_inner());
        let mut t = self.term.lock_unfair();
        feeder.flush_sync(&mut *t, false)
    }

    /// Whether OSC 8 targets go through the filter and link table in this session (false: Windows local shells,
    /// or the legacy parser switch).
    pub fn links_filtered(&self) -> bool {
        self.links.is_some()
    }

    pub fn app_cursor(&self) -> bool {
        self.term.lock().mode().contains(TermMode::APP_CURSOR)
    }

    /// Whether the alternate screen (vim, less, htop) is showing. Cheaper than a snapshot.
    pub fn alt_screen(&self) -> bool {
        self.term.lock().mode().contains(TermMode::ALT_SCREEN)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Highlight {
    None,
    Match,
    Current,
}

/// Highlight of the cell at `p`. Cells arrive in grid order, so `idx` only moves forward: O(cells + matches) per frame.
fn search_highlight(
    visible: &[alacritty_terminal::term::search::Match],
    current: Option<&alacritty_terminal::term::search::Match>,
    p: Point,
    idx: &mut usize,
) -> Highlight {
    while visible.get(*idx).is_some_and(|m| *m.end() < p) {
        *idx += 1;
    }
    match visible.get(*idx) {
        Some(m) if *m.start() <= p => {
            if current == Some(m) {
                Highlight::Current
            } else {
                Highlight::Match
            }
        }
        _ => Highlight::None,
    }
}

impl Session {
    /// Ends the session now, as dropping it would (a user's Disconnect): the PTY's child is hung up, a stream is
    /// closed. The screen and scrollback stay readable; nothing more is read or written. Safe to call twice.
    pub fn shut_down(&self) {
        match &self.io {
            // Ends the I/O thread; dropping the PTY hangs up the child (no orphans, REG-024).
            Io::Pty { sender, io } => {
                let _ = sender.send(Msg::Shutdown);
                // Detach: the thread returns the PTY as it ends and, with no handle left to collect it, drops it.
                if let Ok(mut io) = io.lock() {
                    drop(io.take());
                }
            }
            // Ends both stream threads; the backend's `close` unblocks a pending read.
            Io::Stream(h) => h.shutdown(),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// Parses `prelude` into the terminal locally (nothing is written to the child or stream).
fn seed(term: &FairMutex<Term<Listener>>, prelude: &[u8]) {
    if prelude.is_empty() {
        return;
    }
    let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
    parser.advance(&mut *term.lock(), prelude);
}

/// Bytes that redraw an earlier session's `transcript` ([`Session::transcript`]) followed by a dim `marker` line,
/// for [`Session::spawn_seeded`]. The transcript is reduced to printable text first: every control character except
/// newline and tab is dropped, so nothing in it can act as an escape sequence or make the terminal answer (no
/// replies reach the new session). Trailing blank lines are dropped; the marker is sanitised the same way.
pub fn reconnect_prelude(transcript: &str, marker: &str) -> Vec<u8> {
    fn clean(s: &str) -> String {
        s.chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect()
    }
    let text = clean(transcript);
    let mut lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let mut out = String::with_capacity(text.len() + lines.len() + marker.len() + 16);
    for l in &lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    let marker = clean(marker).replace(['\n', '\t'], " ");
    out.push_str("\x1b[2m");
    out.push_str(&marker);
    out.push_str("\x1b[0m\r\n");
    out.into_bytes()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectKind {
    Simple,
    Word,
    Line,
    Block,
}

fn viewport_point(t: &Term<Listener>, col: u16, row: u16) -> Point {
    let offset = t.grid().display_offset();
    let max_col = t.columns().saturating_sub(1);
    let max_row = t.screen_lines().saturating_sub(1);
    let vp = Point::new(
        usize::from(row).min(max_row),
        Column(usize::from(col).min(max_col)),
    );
    let line = Line(i32::try_from(vp.line).unwrap_or(0) - i32::try_from(offset).unwrap_or(0));
    // Never above the oldest line, even if output pushed the offset past the history (see feed::clamp_display_offset).
    Point::new(line.max(t.topmost_line()), vp.column)
}

fn paste_bytes(text: &str, mode: TermMode, readline_redraw: bool) -> Vec<u8> {
    // Normalise line endings and strip ESC so clipboard text cannot end the bracketed paste early.
    let clean: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        .filter(|c| *c != '\x1b')
        .collect();
    if !mode.contains(TermMode::BRACKETED_PASTE) {
        return clean.into_bytes();
    }

    let mut framed = format!("\x1b[200~{clean}\x1b[201~");
    // Readline redraws its active region on an empty paste without moving the cursor or inserting text.
    if readline_redraw && !clean.is_empty() && !mode.contains(TermMode::ALT_SCREEN) {
        framed.push_str("\x1b[200~\x1b[201~");
    }
    framed.into_bytes()
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    #[test]
    fn readline_redraw_keeps_multiline_text_framed_and_skips_alternate_screen() {
        let text = "один\r\ntwo\nthree\x1b";
        let mode = TermMode::BRACKETED_PASTE;
        let standard = "\x1b[200~один\rtwo\rthree\x1b[201~";
        assert_eq!(
            paste_bytes(text, mode, true),
            format!("{standard}\x1b[200~\x1b[201~").into_bytes()
        );
        assert_eq!(paste_bytes(text, mode, false), standard.as_bytes());
        assert_eq!(
            paste_bytes(text, mode | TermMode::ALT_SCREEN, true),
            standard.as_bytes()
        );
        assert_eq!(
            paste_bytes(text, TermMode::empty(), true),
            "один\rtwo\rthree".as_bytes()
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn size() -> Size {
        Size {
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        }
    }

    fn wait_for(session: &Session, needle: &str) -> bool {
        let p = Palette::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if session
                .snapshot(&p)
                .lines
                .iter()
                .any(|l| l.text.contains(needle))
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn runs_a_program_and_renders_its_output() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), "printf 'hello-myxterm'; sleep 2".into()],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "hello-myxterm"));
    }

    /// VAULT-102 F10: a Bitwarden session key never reaches a shell, even if something put it in the env list.
    #[test]
    fn shells_never_get_a_bitwarden_session_key() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "printf 'bw=[%s]' \"$BW_SESSION\"; sleep 2".into(),
            ],
            env: vec![("BW_SESSION".into(), "leaked-session-key".into())],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "bw=[]"));
    }

    /// TERM-008 / TERM-010 end to end on a real PTY (Unix: the tap parses) or the engine's own loop (Windows).
    #[cfg(unix)]
    #[test]
    fn a_local_shell_gets_marks_links_and_copyable_output() {
        let script = concat!(
            "printf '\\033]133;A\\007$ \\033]133;B\\007make\\r\\n\\033]133;C\\007built ok\\r\\n';",
            "printf '\\033]133;D;2\\007\\033]133;A\\007$ \\033]133;B\\007';",
            "printf 'see \\033]8;;https://example.com/docs\\033\\\\the docs\\033]8;;\\033\\\\ end';",
            "sleep 3"
        );
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "end"));
        let snap = s.snapshot(&Palette::default());
        // Marks: the failed command's prompt row carries exit 2; sentinels never reach the text.
        let marked: Vec<_> = snap
            .lines
            .iter()
            .filter(|l| l.mark.prompt)
            .map(|l| (l.text.trim_end().to_string(), l.mark.exit))
            .collect();
        assert_eq!(marked[0], ("$ make".into(), Some(ExitStatus::Code(2))));
        assert_eq!(marked.len(), 2);
        assert!(
            snap.lines
                .iter()
                .all(|l| !l.text.chars().any(marks::is_sentinel))
        );
        assert_eq!(s.last_command_output().as_deref(), Some("built ok"));
        // Links: the target is the real URI, under the visible text; runs flag the linked cells.
        let row = snap
            .lines
            .iter()
            .position(|l| l.text.contains("the docs"))
            .expect("row");
        let col = snap.lines[row].text.find("the docs").expect("col");
        let hit = s.link_at(col as u16, row as u16).expect("link");
        assert_eq!(hit.uri, "https://example.com/docs");
        assert_eq!(hit.text, "the docs");
        assert!(s.link_at(0, row as u16).is_none(), "\"see\" isn't linked");
        assert!(snap.lines[row].runs.iter().any(|r| r.link));
        s.set_link_hover(Some(hit.key.clone()));
        let snap = s.snapshot(&Palette::default());
        assert!(snap.lines[row].runs.iter().any(|r| r.link_hover));
        assert_eq!(s.visible_links().len(), 1);
        // Transcript and copy never carry sentinels.
        assert!(!s.transcript().chars().any(marks::is_sentinel));
    }

    /// A pane nobody draws has no UI timer: its open synchronized update is applied when output arrives after the
    /// deadline. No `flush_sync` here; `wait_for` only reads the screen.
    #[cfg(unix)]
    #[test]
    fn later_output_applies_a_synchronized_update_left_open_past_its_deadline() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "printf 'before\\r\\n\\033[?2026hinside-sync'; sleep 0.5; printf ' later'; sleep 5"
                    .into(),
            ],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "before"));
        assert!(
            wait_for(&s, "inside-sync"),
            "applied by the I/O thread when the next output came"
        );
    }

    /// R1 M4: a synchronized update left open on a local PTY is flushed by the UI's one-shot timer (here: by hand).
    #[cfg(unix)]
    #[test]
    fn an_open_synchronized_update_is_flushed_after_its_deadline() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "printf 'before\\r\\n\\033[?2026hinside-sync'; sleep 5".into(),
            ],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "before"));
        let deadline = Instant::now() + Duration::from_secs(5);
        let d = loop {
            if let Some(d) = s.sync_deadline() {
                break d;
            }
            assert!(Instant::now() < deadline, "no sync deadline published");
            std::thread::sleep(Duration::from_millis(10));
        };
        std::thread::sleep(d.saturating_duration_since(Instant::now()) + Duration::from_millis(20));
        assert!(s.flush_sync());
        assert!(wait_for(&s, "inside-sync"));
        assert_eq!(s.sync_deadline(), None);
    }

    /// The same on a stream session (built-in SSH, telnet, serial use this path).
    #[test]
    fn a_stream_session_gets_marks_and_links() {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        struct Chan(mpsc::Receiver<Vec<u8>>, Vec<u8>);
        impl std::io::Read for Chan {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.1.is_empty() {
                    match self.0.recv() {
                        Ok(b) => self.1 = b,
                        Err(_) => return Ok(0),
                    }
                }
                let n = self.1.len().min(buf.len());
                buf[..n].copy_from_slice(&self.1[..n]);
                self.1.drain(..n);
                Ok(n)
            }
        }
        let rx = std::sync::Mutex::new(Some(rx));
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(Chan(rx.lock().unwrap().take().unwrap(), Vec::new())),
                    writer: Box::new(std::io::sink()),
                    control: Arc::new(NoControl),
                    banner: None,
                })
            }),
        };
        let s = Session::spawn_stream(spec, size(), |_| {}).expect("spawn");
        for chunk in [
            &b"\x1b]133;A\x07$ \x1b]13"[..],
            b"3;B\x07ls\r\n\x1b]133;C\x07a\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ",
            b"\x1b]8;id=1;ssh://db1\x07db1\x1b]8;;\x07 done",
        ] {
            tx.send(chunk.to_vec()).unwrap();
        }
        assert!(wait_for(&s, "done"));
        let snap = s.snapshot(&Palette::default());
        let prompts = snap.lines.iter().filter(|l| l.mark.prompt).count();
        assert_eq!(prompts, 2);
        assert_eq!(s.last_command_output().as_deref(), Some("a"));
        let row = snap
            .lines
            .iter()
            .position(|l| l.text.contains("db1"))
            .unwrap();
        let col = snap.lines[row].text.find("db1").unwrap();
        assert_eq!(
            s.link_at(col as u16, row as u16).map(|h| h.uri).as_deref(),
            Some("ssh://db1")
        );
        assert!(s.links_filtered());
        assert!(s.jump_prompt(true) || snap.history == 0);
    }

    /// A stand-in for an in-band transfer (XFER-101): everything from `{` to `}` (across chunks) is protocol and taken
    /// out; the rest is compacted to the front, like the ZMODEM engine does at a transfer's end.
    #[derive(Default)]
    struct Fence {
        inside: bool,
    }

    impl OutputFilter for Fence {
        fn filter(&mut self, chunk: &mut [u8]) -> usize {
            let mut keep = 0;
            for i in 0..chunk.len() {
                let b = chunk[i];
                match (self.inside, b) {
                    (false, b'{') => self.inside = true,
                    (true, b'}') => self.inside = false,
                    (true, _) => {}
                    (false, _) => {
                        chunk[keep] = b;
                        keep += 1;
                    }
                }
            }
            keep
        }
    }

    /// Output with a "transfer" in the middle that carries OSC 133 / OSC 8 bytes of its own: none of them may reach
    /// the OSC filter or the grid; the link before it and the prompt after it must.
    const FENCED: &[u8] = b"pre \x1b]8;;http://a.example/\x07L1\x1b]8;;\x07 {\x1b]133;A\x07\x1b]8;;http://evil.example/\x07EVIL\x1b]133;D;1\x07} post\x1b]133;A\x07$ done";

    fn check_fenced(s: &Session) {
        assert!(wait_for(s, "done"));
        let snap = s.snapshot(&Palette::default());
        let all: String = snap.lines.iter().map(|l| l.text.as_str()).collect();
        assert!(!all.contains("EVIL"), "{all}");
        assert!(all.contains("pre L1  post$ done"), "{all}");
        assert_eq!(snap.lines.iter().filter(|l| l.mark.prompt).count(), 1);
        assert!(snap.lines.iter().all(|l| l.mark.exit.is_none()));
        let row = snap
            .lines
            .iter()
            .position(|l| l.text.contains("post"))
            .unwrap();
        let text = &snap.lines[row].text;
        let at = |needle: &str| {
            s.link_at(text.find(needle).unwrap() as u16, row as u16)
                .map(|h| h.uri)
        };
        assert_eq!(at("L1").as_deref(), Some("http://a.example/"));
        assert_eq!(at("post"), None, "a link opened inside the transfer leaked");
    }

    /// XFER-101 + TERM-008/010 on a stream session: the transfer filter sees raw bytes first, the OSC filter only
    /// what it leaves, and both resume after the transfer.
    #[test]
    fn a_stream_transfer_hides_its_bytes_from_the_osc_filter() {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        struct Chan(mpsc::Receiver<Vec<u8>>, Vec<u8>);
        impl std::io::Read for Chan {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.1.is_empty() {
                    match self.0.recv() {
                        Ok(b) => self.1 = b,
                        Err(_) => return Ok(0),
                    }
                }
                let n = self.1.len().min(buf.len());
                buf[..n].copy_from_slice(&self.1[..n]);
                self.1.drain(..n);
                Ok(n)
            }
        }
        let rx = std::sync::Mutex::new(Some(rx));
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(Chan(rx.lock().unwrap().take().unwrap(), Vec::new())),
                    writer: Box::new(std::io::sink()),
                    control: Arc::new(NoControl),
                    banner: None,
                })
            }),
        };
        let s = Session::spawn_stream(spec, size(), |_| {}).expect("spawn");
        s.set_output_filter(Some(Box::new(Fence::default())))
            .expect("filter");
        // Split everywhere that matters: inside the transfer's own OSCs and right at its edges.
        for chunk in FENCED.chunks(7) {
            tx.send(chunk.to_vec()).unwrap();
        }
        check_fenced(&s);
    }

    /// The same through the PTY tap (local shells on Unix): transfer filter, then the session's own OSC filter.
    #[cfg(unix)]
    #[test]
    fn a_pty_transfer_hides_its_bytes_from_the_osc_filter() {
        let mut script = String::from("read x; printf '");
        for b in FENCED {
            script += &format!("\\{:03o}", b);
        }
        script.push('\'');
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), script],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        s.set_output_filter(Some(Box::new(Fence::default())))
            .expect("filter");
        // The filter is in place before the shell prints anything (it waits for this line).
        s.write(b"\r".to_vec());
        check_fenced(&s);
    }

    #[test]
    fn input_reaches_the_child_and_echo_comes_back() {
        let cmd = Command {
            program: Some("/bin/cat".into()),
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        s.write(b"typed-text\r".to_vec());
        assert!(wait_for(&s, "typed-text"));
    }

    #[test]
    fn colours_are_resolved_into_runs() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "printf '\\033[31mRED\\033[0m plain'; sleep 2".into(),
            ],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "RED plain"));
        let p = Palette::default();
        let snap = s.snapshot(&p);
        let line = snap
            .lines
            .iter()
            .find(|l| l.text.contains("RED"))
            .expect("line");
        assert_eq!(line.runs[0].fg, p.ansi[1], "first run is ANSI red");
        assert_ne!(line.runs[1].fg, p.ansi[1], "reset after RED");
    }

    /// A user's Disconnect: the child is hung up at once, the screen stays readable, a second call is harmless.
    #[cfg(unix)]
    #[test]
    fn shut_down_ends_the_child_and_keeps_the_screen() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), "printf 'pid=%s;' $$; exec sleep 30".into()],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "pid="));
        let text = s.transcript();
        let pid: String = text
            .split("pid=")
            .nth(1)
            .and_then(|r| r.split(';').next())
            .expect("pid")
            .trim()
            .to_string();
        let alive = |pid: &str| {
            std::process::Command::new("kill")
                .args(["-0", pid])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|st| st.success())
        };
        assert!(alive(&pid));
        s.shut_down();
        s.shut_down();
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(&pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(&pid), "the child is gone after shut_down");
        assert!(s.transcript().contains("pid="), "the screen stays readable");
        s.write(b"ignored".to_vec());
    }

    #[test]
    fn notifies_damage_and_exit() {
        let (tx, rx) = mpsc::channel();
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), "printf x".into()],
            ..Default::default()
        };
        let _s = Session::spawn(&cmd, size(), move |n| {
            let _ = tx.send(n);
        })
        .expect("spawn");
        // The child can exit before its output is read (seen on Linux): the engine then reports
        // `Exited` first and drains the PTY into a final `Damage`. Wait for both, in either order.
        let (mut saw_damage, mut saw_exit) = (false, false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !(saw_damage && saw_exit) {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Notice::Damage) => saw_damage = true,
                Ok(Notice::Exited) => saw_exit = true,
                _ => {}
            }
        }
        assert!(saw_damage, "got a damage notice");
        assert!(saw_exit, "got an exit notice");
    }

    #[test]
    fn osc7_from_the_shell_becomes_a_cwd_notice_and_output_is_unchanged() {
        let (tx, rx) = mpsc::channel();
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                // A bogus report first (traversal), then a real one split across two writes, then visible text.
                "printf '\\033]7;file://h/a/../b\\007'; printf '\\033]7;file://Box1/tmp/my%%20'; \
                 sleep 0.1; printf 'dir\\033\\\\after-osc7'; sleep 2"
                    .into(),
            ],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), move |n| {
            let _ = tx.send(n);
        })
        .expect("spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut cwds = Vec::new();
        while Instant::now() < deadline && cwds.is_empty() {
            if let Ok(Notice::Cwd) = rx.recv_timeout(Duration::from_millis(200))
                && let Some(wd) = s.take_cwd()
            {
                cwds.push(wd);
            }
        }
        assert_eq!(
            cwds,
            vec![WorkingDir {
                host: "box1".into(),
                path: "/tmp/my dir".into()
            }]
        );
        assert!(
            wait_for(&s, "after-osc7"),
            "the VT parser still sees the bytes"
        );
        let snap = s.snapshot(&Palette::default());
        assert!(
            !snap.lines.iter().any(|l| l.text.contains("file://")),
            "OSC 7 is not printed"
        );
    }

    /// TERM-014 / REG-029: a password typed at a prompt that turned echo off never reaches the output tee (which is
    /// all session logging sees); the prompt and what follows do.
    #[test]
    fn a_no_echo_password_never_reaches_the_output_tee() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "stty -echo; printf 'Password: '; read pw; stty echo; printf '\\ngot %s chars\\n' \"${#pw}\"; sleep 2"
                    .into(),
            ],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        s.set_output_sink(Some(Box::new(move |b: &[u8]| {
            s2.lock().expect("seen").extend_from_slice(b)
        })))
        .expect("PTY output can be observed on Unix");
        assert!(wait_for(&s, "Password:"));
        s.write(b"hunter2-s3cret\r".to_vec());
        assert!(wait_for(&s, "got 14 chars"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline
            && !String::from_utf8_lossy(&seen.lock().expect("seen")).contains("chars")
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let logged = String::from_utf8_lossy(&seen.lock().expect("seen")).into_owned();
        assert!(logged.contains("got 14 chars"), "{logged:?}");
        assert!(!logged.contains("hunter2"), "secret in the tee: {logged:?}");
        assert!(!s.transcript().contains("hunter2"));
    }

    /// TERM-014 "lock input on failure": while the lock is set, typed bytes and pastes never reach the PTY.
    #[test]
    fn the_input_lock_keeps_every_byte_from_the_pty() {
        let cmd = Command {
            program: Some("/bin/cat".into()),
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        let lock = s.input_lock();
        lock.store(true, Ordering::Release);
        s.write(b"locked-typing\r".to_vec());
        s.paste("locked-paste\n");
        std::thread::sleep(Duration::from_millis(300));
        lock.store(false, Ordering::Release);
        s.write(b"unlocked\r".to_vec());
        assert!(wait_for(&s, "unlocked"));
        assert!(!s.transcript().contains("locked-"), "{}", s.transcript());
    }

    #[test]
    fn resize_changes_the_grid() {
        let cmd = Command {
            program: Some("/bin/cat".into()),
            ..Default::default()
        };
        let mut s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        s.resize(Size {
            cols: 100,
            rows: 30,
            cell_width: 8,
            cell_height: 16,
        });
        let snap = s.snapshot(&Palette::default());
        assert_eq!((snap.cols, snap.rows), (100, 30));
    }

    #[test]
    fn selection_copies_text() {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), "printf 'copy-me please'; sleep 2".into()],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), |_| {}).expect("spawn");
        assert!(wait_for(&s, "copy-me"));
        s.selection_start(0, 0, SelectKind::Simple);
        s.selection_update(6, 0);
        assert_eq!(s.selection_text().as_deref(), Some("copy-me"));
    }

    #[test]
    fn a_pty_exit_reports_the_exit_code() {
        let (tx, rx) = mpsc::channel();
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), "exit 3".into()],
            ..Default::default()
        };
        let s = Session::spawn(&cmd, size(), move |n| {
            let _ = tx.send(n);
        })
        .expect("spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && s.exit_reason().is_none() {
            let _ = rx.recv_timeout(Duration::from_millis(100));
        }
        assert_eq!(s.exit_reason().as_deref(), Some("exit code 3"));
    }

    #[test]
    fn prelude_is_printable_text_with_a_dim_marker() {
        // ESC, BEL and other controls from the transcript can never become sequences in the new session.
        let p = reconnect_prelude(
            "ok line\n\x1b]52;c;ZXZpbA==\x07bad\x1b[2J\n\tindented   \n\n\n",
            "— reconnected 14:03 —\x1b[31m",
        );
        let text = String::from_utf8(p).expect("utf-8");
        assert_eq!(
            text,
            "ok line\r\n]52;c;ZXZpbA==bad[2J\r\n\tindented\r\n\x1b[2m— reconnected 14:03 —[31m\x1b[0m\r\n"
        );
        assert_eq!(text.matches('\x1b').count(), 2, "only the marker's own SGR");
        assert_eq!(
            reconnect_prelude("", "m"),
            b"\x1b[2mm\x1b[0m\r\n".to_vec(),
            "an empty transcript is just the marker"
        );
    }

    #[test]
    fn a_seeded_session_shows_the_old_transcript_then_the_new_output() {
        let old = sh(r"printf 'before-drop one\nbefore-drop two\n'", size());
        assert!(wait_for(&old, "before-drop two"));
        let transcript = old.transcript();
        assert!(
            transcript.contains("before-drop one\nbefore-drop two"),
            "{transcript:?}"
        );
        let prelude = reconnect_prelude(&transcript, "-- reconnected --");
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), "printf 'after-reconnect'; sleep 5".into()],
            ..Default::default()
        };
        let new = Session::spawn_seeded(&cmd, size(), &prelude, |_| {}).expect("spawn");
        assert!(wait_for(&new, "after-reconnect"));
        let lines: Vec<String> = new
            .snapshot(&Palette::default())
            .lines
            .into_iter()
            .map(|l| l.text.trim_end().to_string())
            .collect();
        let at = |needle: &str| {
            lines
                .iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("{needle} missing: {lines:?}"))
        };
        assert!(at("before-drop one") < at("before-drop two"));
        assert!(at("before-drop two") < at("-- reconnected --"));
        assert!(at("-- reconnected --") < at("after-reconnect"));
        // The marker is drawn dim.
        let p = Palette::default();
        let marker = &new.snapshot(&p).lines[at("-- reconnected --")];
        assert_ne!(marker.runs[0].fg, p.foreground, "{:?}", marker.runs);
    }

    fn sh(script: &str, size: Size) -> Session {
        let cmd = Command {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), format!("{script}; sleep 5")],
            ..Default::default()
        };
        Session::spawn(&cmd, size, |_| {}).expect("spawn")
    }

    fn texts(s: &Session, r: &SearchResults) -> Vec<String> {
        r.matches.iter().map(|m| s.match_text(m)).collect()
    }

    const PLAIN: SearchOptions = SearchOptions {
        case_sensitive: false,
        regex: false,
    };
    const REGEX: SearchOptions = SearchOptions {
        case_sensitive: false,
        regex: true,
    };

    #[test]
    fn search_is_case_insensitive_unless_asked() {
        let s = sh("printf 'Error error ERROR end'", size());
        assert!(wait_for(&s, "end"));
        let any = s.search("error", PLAIN).expect("search");
        assert_eq!(
            texts(&s, &any),
            ["ERROR", "error", "Error"],
            "newest (rightmost) first"
        );
        let exact = SearchOptions {
            case_sensitive: true,
            ..PLAIN
        };
        assert_eq!(
            texts(&s, &s.search("error", exact).expect("search")),
            ["error"]
        );
        assert_eq!(
            texts(&s, &s.search("ERROR", exact).expect("search")),
            ["ERROR"]
        );
        // Upper case in the query doesn't silently switch to case-sensitive (no hidden smart-case).
        assert_eq!(s.search("ERROR", PLAIN).expect("search").matches.len(), 3);
    }

    #[test]
    fn search_regex_and_literal_modes() {
        let s = sh("printf 'id=42 id=7 id=x a.c abc end'", size());
        assert!(wait_for(&s, "end"));
        assert_eq!(
            texts(&s, &s.search(r"id=\d+", REGEX).expect("search")),
            ["id=7", "id=42"]
        );
        assert!(
            s.search(r"id=\d+", PLAIN)
                .expect("search")
                .matches
                .is_empty(),
            "literal mode doesn't interpret the regex"
        );
        // "." is literal unless regex mode is on.
        assert_eq!(texts(&s, &s.search("a.c", PLAIN).expect("search")), ["a.c"]);
        assert_eq!(s.search("a.c", REGEX).expect("search").matches.len(), 2);
        assert!(matches!(
            s.search("(", REGEX),
            Err(SearchError::InvalidRegex(_))
        ));
        assert_eq!(s.search("", PLAIN), Err(SearchError::Empty));
    }

    #[test]
    fn search_spans_soft_wraps_but_not_newlines() {
        let narrow = Size { cols: 20, ..size() };
        // 16 x's then HELLOWORLD: the word wraps after "HELL" at column 20.
        let s = sh(
            r"printf 'xxxxxxxxxxxxxxxxHELLOWORLD\nHELLO\nWORLD\nend'",
            narrow,
        );
        assert!(wait_for(&s, "end"));
        let r = s.search("helloworld", PLAIN).expect("search");
        assert_eq!(
            r.matches.len(),
            1,
            "the hard newline between HELLO and WORLD isn't crossed"
        );
        let m = r.matches[0];
        assert_eq!((m.start.line, m.start.col), (0, 16));
        assert_eq!((m.end.line, m.end.col), (1, 5));
        assert_eq!(s.match_text(&m), "HELLOWORLD");
    }

    /// The scrollbar's view of the scrollback (BUG #175): position and history, and a jump to an offset, clamped.
    #[test]
    fn scroll_position_and_scroll_to_offset() {
        let s = sh(
            r"i=0; while [ $i -lt 100 ]; do echo line $i; i=$((i+1)); done; printf 'end'",
            size(),
        );
        assert!(wait_for(&s, "end"));
        let (offset, history) = s.scroll_position();
        assert_eq!(offset, 0, "live at the bottom");
        assert!(history > 50, "history {history}");
        s.scroll_to_offset(10);
        assert_eq!(s.scroll_position(), (10, history));
        s.scroll_to_offset(usize::MAX);
        assert_eq!(
            s.scroll_position(),
            (history, history),
            "clamped to the top"
        );
        s.scroll_to_offset(0);
        assert_eq!(s.scroll_position(), (0, history));
    }

    #[test]
    fn search_reaches_scrollback_and_find_scrolls_to_it() {
        let s = sh(
            r"printf 'needle-one\n'; i=0; while [ $i -lt 100 ]; do echo filler $i; i=$((i+1)); done; printf 'needle-two\nend'",
            size(),
        );
        assert!(wait_for(&s, "end"));
        let r = s.search("needle", PLAIN).expect("search");
        assert_eq!(r.matches.len(), 2);
        assert!(
            r.matches[1].start.line < 0,
            "the older match is in scrollback"
        );

        let status = s.find("needle", PLAIN).expect("find");
        assert_eq!(
            (status.current, status.total, status.capped),
            (Some(1), 2, false)
        );
        assert_eq!(
            s.snapshot(&Palette::default()).display_offset,
            0,
            "the newest match is on screen"
        );
        let older = s.find_step(true).expect("active");
        assert_eq!(older.current, Some(2));
        let snap = s.snapshot(&Palette::default());
        assert!(snap.display_offset > 0, "scrolled back to the older match");
        assert!(snap.lines.iter().any(|l| l.text.contains("needle-one")));
        assert_eq!(
            s.find_step(true).expect("active").current,
            Some(1),
            "wraps around"
        );
        assert_eq!(
            s.find_step(false).expect("active").current,
            Some(2),
            "and back"
        );
        s.find_clear();
        assert!(!s.find_active());
        assert_eq!(s.find_step(true), None);
    }

    #[test]
    fn find_highlights_matches_and_emphasises_the_current_one() {
        let s = sh("printf 'abc xx abc yy abc end'", size());
        assert!(wait_for(&s, "end"));
        let p = Palette::default();
        s.find("abc", PLAIN).expect("find");
        let snap = s.snapshot(&p);
        let line = snap
            .lines
            .iter()
            .find(|l| l.text.contains("abc"))
            .expect("line");
        let current = line
            .runs
            .iter()
            .filter(|r| r.bg == Some(p.search_current))
            .count();
        let others = line
            .runs
            .iter()
            .filter(|r| r.bg == Some(p.search_match))
            .count();
        assert_eq!((current, others), (1, 2), "{:?}", line.runs);
        // The current match is the newest (rightmost) one, drawn in the current-match text colour.
        let yy = line.text.rfind("yy").expect("yy");
        let mut byte = 0;
        for run in &line.runs {
            if run.bg == Some(p.search_current) {
                assert_eq!(&line.text[byte..byte + run.len], "abc");
                assert_eq!(run.fg, p.search_current_text);
                assert!(byte > yy);
            }
            byte += run.len;
        }
        s.find_clear();
        let snap = s.snapshot(&p);
        let line = snap
            .lines
            .iter()
            .find(|l| l.text.contains("abc"))
            .expect("line");
        assert!(
            line.runs.iter().all(|r| r.bg.is_none()),
            "highlights end with the find"
        );
    }

    #[test]
    fn match_count_is_capped() {
        let s = sh(
            "i=0; while [ $i -lt 1200 ]; do printf 'ab '; i=$((i+1)); done; printf end",
            size(),
        );
        assert!(wait_for(&s, "end"));
        let r = s.search("ab", PLAIN).expect("search");
        assert!(r.capped);
        assert_eq!(r.matches.len(), MAX_MATCHES);
        let st = s.find("ab", PLAIN).expect("find");
        assert_eq!(
            (st.current, st.total, st.capped),
            (Some(1), MAX_MATCHES, true)
        );
    }

    #[test]
    fn find_never_changes_the_grid_size() {
        let s = sh(
            "i=0; while [ $i -lt 60 ]; do echo row $i; i=$((i+1)); done; printf end",
            size(),
        );
        assert!(wait_for(&s, "end"));
        let grid = |s: &Session| {
            let snap = s.snapshot(&Palette::default());
            (s.size(), snap.cols, snap.rows)
        };
        let before = grid(&s);
        s.find("row", PLAIN).expect("find");
        for older in [true, true, false, true] {
            s.find_step(older);
        }
        assert_eq!(grid(&s), before, "while the find is active");
        let _ = s.find("(", REGEX);
        s.find_clear();
        assert_eq!(grid(&s), before, "after it ends");
    }

    /// Timing probe for the bounded-work claim; run with `--run-ignored only`. Numbers are printed, not asserted.
    #[test]
    #[ignore = "timing probe"]
    fn search_timing_full_scrollback() {
        let wide = Size {
            cols: 120,
            rows: 40,
            cell_width: 8,
            cell_height: 16,
        };
        let s = sh(
            r#"awk 'BEGIN { for (i = 0; i < 12000; i++) printf "%05d lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt\n", i; printf "end" }'"#,
            wide,
        );
        assert!(wait_for(&s, "end"));
        eprintln!("history lines: {}", s.snapshot(&Palette::default()).history);
        let t = Instant::now();
        let r = s.search("no-such-text", PLAIN).expect("search");
        eprintln!("full scan, 0 matches: {:?}", t.elapsed());
        assert!(r.matches.is_empty());
        let t = Instant::now();
        let r = s.search("02042", PLAIN).expect("search");
        eprintln!(
            "full scan, rare match: {:?} ({} found)",
            t.elapsed(),
            r.matches.len()
        );
        let t = Instant::now();
        let st = s.find("tempor", PLAIN).expect("find");
        eprintln!("find, capped at {MAX_MATCHES}: {:?} ({st:?})", t.elapsed());
        let t = Instant::now();
        let st = s.find("no-such-text", PLAIN).expect("find");
        eprintln!("find, 0 matches: {:?} ({st:?})", t.elapsed());
        s.find("tempor", PLAIN).expect("find");
        let t = Instant::now();
        let _ = s.snapshot(&Palette::default());
        eprintln!("snapshot with highlights: {:?}", t.elapsed());
        s.find_clear();
        let t = Instant::now();
        let _ = s.snapshot(&Palette::default());
        eprintln!("snapshot without find: {:?}", t.elapsed());
    }
}

/// QA W-S-1 on the real ConPTY: a fresh local shell, and the same shell after the pane's first resizes, has no
/// history before anything ran (the scrollbar of issue #175 showed a full-height thumb there).
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn size(cols: u16, rows: u16) -> Size {
        Size {
            cols,
            rows,
            cell_width: 8,
            cell_height: 16,
        }
    }

    fn history_text(s: &Session) -> String {
        let t = s.term.lock();
        let h = t.grid().history_size();
        (1..=h)
            .map(|i| {
                let row = &t.grid()[alacritty_terminal::index::Line(-(i as i32))];
                (0..t.columns())
                    .map(|c| row[alacritty_terminal::index::Column(c)].c)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }

    fn wait_for_prompt(s: &Session) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if s.snapshot(&Palette::default())
                .lines
                .iter()
                .any(|l| l.text.trim_end().ends_with('>'))
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn a_fresh_local_shell_has_no_history_also_after_resizes() {
        let cmd = Command {
            program: Some("cmd.exe".into()),
            args: vec!["/q".into(), "/k".into(), "prompt $G".into()],
            ..Default::default()
        };
        let mut s = Session::spawn(&cmd, size(100, 30), |_| {}).expect("spawn");
        assert!(wait_for_prompt(&s), "no prompt");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(s.scroll_position().1, 0, "start: [{}]", history_text(&s));
        for (cols, rows) in [(80, 20), (120, 40), (90, 25)] {
            s.resize(size(cols, rows));
            // ConPTY repaints after a resize: give it time to arrive.
            std::thread::sleep(Duration::from_millis(800));
            let _ = s.snapshot(&Palette::default());
            assert_eq!(
                s.scroll_position().1,
                0,
                "after {cols}x{rows}: [{}]",
                history_text(&s)
            );
        }
    }
}
