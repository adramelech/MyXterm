// Modified by the MyXterm project; see MYXTERM_PATCH.md. (This file is new.)
//! Ctrl+C on Windows: ends the command line that is running, never the shell.
//!
//! The program that embeds the shell installs the console handler and calls [`pressed`] from it. On
//! other systems nobody does, and nothing here changes anything.
//!
//! Windows sends no signal. It starts a thread in every process attached to the console and asks
//! that process's handlers; with none of its own, the process ends. So the shell needs a handler to
//! stay alive, and its loops need a place to look at, because no program may be running that could
//! be seen dying (`while :; do :; done`).
//!
//! The rule is bash's:
//! * No program is running in the foreground: the command line ends at once.
//! * A program is running: it gets Ctrl+C too. If it ends because of it, the command line ends as
//!   well. If it takes Ctrl+C for something of its own and goes on or ends normally (an editor, a
//!   Python prompt), the script goes on.
//! * A program that has only just been started may not be attached to the console yet: Windows then
//!   doesn't tell it. Without more, `while :; do date; done` would lose about every third Ctrl+C, and
//!   `sleep 100` would sleep on. So the command line ends when a program younger than [`YOUNG`] does.
//!   If it still runs after [`GRACE`], everybody is told once more ([`SEND_AGAIN`]): it may have been
//!   attached a moment too late, which nobody can see. If it wasn't attached at all, it is ended by
//!   force after that.
//! * A program with a window of its own (`notepad`) is never attached, whenever the key comes. It isn't
//!   ended by force, because it may hold text that nobody has saved: the shell waits for it.
//! * The key may come right after Enter, before the line has begun. The program that embeds the shell tells when the line was
//!   typed ([`line_entered`]).
//!
//! "Ends" means: each pipeline that starts or finishes afterwards reports status 130 and leaves the
//! function or script around it. Background lists never look.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const YOUNG: Duration = Duration::from_millis(500);
const GRACE: Duration = Duration::from_millis(200);

/// How often Ctrl+C was pressed.
static PRESSED: AtomicU64 = AtomicU64::new(0);
/// How often a command line was to end because of it.
static STOPS: AtomicU64 = AtomicU64::new(0);
/// How many foreground programs are being waited for.
static WAITING: AtomicUsize = AtomicUsize::new(0);
/// When Ctrl+C was pressed last, in milliseconds after [`START`].
static PRESSED_AT: AtomicU64 = AtomicU64::new(u64::MAX);
static START: LazyLock<Instant> = LazyLock::new(Instant::now);
/// The processes that were attached to the console then.
static ATTACHED: Mutex<Option<Vec<u32>>> = Mutex::new(None);
/// Sends Ctrl+C once more to every process of the console. The handler must not call [`pressed`] for it.
/// Set by the program that installs the handler.
pub static SEND_AGAIN: OnceLock<fn()> = OnceLock::new();
/// Wakes those who wait for a program.
static PRESS: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn milliseconds(at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(*START).as_millis()).unwrap_or(u64::MAX)
}

/// `ExitStatus::code` of a program that ended through Ctrl+C (`STATUS_CONTROL_C_EXIT`).
pub(crate) const CONTROL_C_EXIT: i32 = 0xC000_013A_u32.cast_signed();

/// Reports one press of Ctrl+C. Called on a thread of its own by the console handler.
///
/// # Arguments
///
/// * `attached` - The IDs of the processes that are attached to the console, if known.
pub fn pressed(attached: Option<&[u32]>) {
    *ATTACHED.lock().unwrap_or_else(PoisonError::into_inner) = attached.map(Into::into);
    PRESSED_AT.store(milliseconds(Instant::now()), Ordering::SeqCst);
    PRESSED.fetch_add(1, Ordering::SeqCst);
    PRESS.notify_waiters();
    if WAITING.load(Ordering::SeqCst) == 0 {
        STOPS.fetch_add(1, Ordering::SeqCst);
    }
}

/// What [`STOPS`] was before the user entered the line that runs next; `u64::MAX` when there is none.
static BEFORE_LINE: AtomicU64 = AtomicU64::new(u64::MAX);

/// How often a command line was to end so far, for [`line_entered`].
pub fn stops() -> u64 {
    STOPS.load(Ordering::SeqCst)
}

/// The user has entered a line: it also ends with a Ctrl+C that came before the shell began to run it. A line of one loop
/// would otherwise go on although the key was pressed after Enter.
///
/// # Arguments
///
/// * `before` - What [`stops`] was while the line was being typed.
pub fn line_entered(before: u64) {
    BEFORE_LINE.store(before, Ordering::SeqCst);
}

/// Whether, and since when, a command line looks for Ctrl+C.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Interruptible(Option<u64>);

impl Default for Interruptible {
    /// A command line that starts now.
    fn default() -> Self {
        Self(Some(STOPS.load(Ordering::SeqCst)))
    }
}

impl Interruptible {
    /// The line that the user has just entered, once ([`line_entered`]).
    pub(crate) fn entered_line() -> Option<Self> {
        let before = BEFORE_LINE.swap(u64::MAX, Ordering::SeqCst);
        (before != u64::MAX).then_some(Self(Some(before)))
    }

    /// A list in the background, which Ctrl+C is not meant for.
    pub(crate) const NEVER: Self = Self(None);

    /// Whether the command line is to end.
    pub(crate) fn is_interrupted(self) -> bool {
        self.0
            .is_some_and(|start| start != STOPS.load(Ordering::SeqCst))
    }

    /// Notes that a program is about to be waited for in the foreground.
    pub(crate) fn wait_for_program(
        self,
        start: &Start,
        id: Option<u32>,
    ) -> Option<ForegroundProgram> {
        self.0?;
        WAITING.fetch_add(1, Ordering::SeqCst);
        Some(ForegroundProgram {
            command_line: self,
            pressed_before: PRESSED.load(Ordering::SeqCst),
            begun: milliseconds(start.begun),
            started: milliseconds(start.started),
            program: start.program.clone(),
            id,
        })
    }
}

/// How a program was started.
pub(crate) struct Start {
    /// Before Windows was asked. That can take long: a virus scanner may read the program first.
    pub begun: Instant,
    /// When the program was there.
    pub started: Instant,
    pub program: PathBuf,
    /// Ends the program by force.
    pub end: tokio::sync::Notify,
}

/// Whether the file is a program with a window of its own. So is, to be safe, one that can't be read,
/// such as the names Windows gives to programs of its Store. A file that is no `.exe` is a batch file.
fn has_a_window(program: &Path) -> bool {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const WINDOWS_GUI: u16 = 2;

    let subsystem = || -> std::io::Result<Option<u16>> {
        let mut file = std::fs::File::open(program)?;
        let mut mark = [0; 2];
        file.read_exact(&mut mark)?;
        if mark != *b"MZ" {
            return Ok(None);
        }
        let mut header = [0; 4];
        file.seek(SeekFrom::Start(0x3C))?;
        file.read_exact(&mut header)?;
        // The signature (4 bytes), the file header (20), and 68 bytes into the optional header.
        file.seek(SeekFrom::Start(u64::from(u32::from_le_bytes(header)) + 92))?;
        let mut subsystem = [0; 2];
        file.read_exact(&mut subsystem)?;
        Ok(Some(u16::from_le_bytes(subsystem)))
    };
    subsystem().map_or(true, |found| found == Some(WINDOWS_GUI))
}

/// A program that is being waited for in the foreground.
pub(crate) struct ForegroundProgram {
    command_line: Interruptible,
    pressed_before: u64,
    begun: u64,
    started: u64,
    program: PathBuf,
    id: Option<u32>,
}

impl ForegroundProgram {
    /// Whether Ctrl+C was pressed while the program was starting or soon after.
    fn is_early(&self) -> bool {
        // Between two looks of the shell, while it was starting the program.
        self.command_line.is_interrupted() || self.was_young()
    }

    fn was_young(&self) -> bool {
        let pressed = PRESSED_AT.load(Ordering::SeqCst);
        pressed >= self.begun
            && u128::from(pressed.saturating_sub(self.started)) < YOUNG.as_millis()
    }

    /// Whether Ctrl+C came so early that Windows didn't tell the program.
    fn is_missed(&self) -> bool {
        self.is_early()
            && self.id.is_some_and(|id| {
                ATTACHED
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|attached| !attached.contains(&id))
            })
            && !has_a_window(&self.program)
    }

    /// Returns when the program has to be ended because it has missed Ctrl+C.
    pub(crate) async fn missed(&self) {
        let grace = || tokio::task::spawn_blocking(|| std::thread::sleep(GRACE));
        loop {
            let mut press = std::pin::pin!(PRESS.notified());
            press.as_mut().enable();
            if self.is_early() {
                let _ = grace().await;
                if self.was_young()
                    && let Some(send_again) = SEND_AGAIN.get()
                {
                    send_again();
                    let _ = grace().await;
                }
                if self.is_missed() {
                    return;
                }
            }
            press.await;
        }
    }

    /// Notes that the program ended, with status 130 or not.
    pub(crate) fn ended(self, interrupted: bool) {
        if self.command_line.is_interrupted() {
            return;
        }
        if self.is_early() && (interrupted || !has_a_window(&self.program)) {
            STOPS.fetch_add(1, Ordering::SeqCst);
            return;
        }
        if !interrupted {
            return;
        }
        // Our own handler runs on another thread, and the program may be gone before it.
        for _ in 0..20 {
            if PRESSED.load(Ordering::SeqCst) != self.pressed_before {
                STOPS.fetch_add(1, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for ForegroundProgram {
    fn drop(&mut self) {
        WAITING.fetch_sub(1, Ordering::SeqCst);
    }
}
