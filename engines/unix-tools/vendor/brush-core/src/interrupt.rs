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
//!   `sleep 100` would sleep on. So the command line ends when a program younger than [`YOUNG`] does,
//!   and one that wasn't attached is ended by force after [`GRACE`].
//!
//! "Ends" means: each pipeline that starts or finishes afterwards reports status 130 and leaves the
//! function or script around it. Background lists never look.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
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
    /// A list in the background, which Ctrl+C is not meant for.
    pub(crate) const NEVER: Self = Self(None);

    /// Whether the command line is to end.
    pub(crate) fn is_interrupted(self) -> bool {
        self.0
            .is_some_and(|start| start != STOPS.load(Ordering::SeqCst))
    }

    /// Notes that a program, started at `started`, is about to be waited for in the foreground.
    pub(crate) fn wait_for_program(
        self,
        started: Instant,
        id: Option<u32>,
    ) -> Option<ForegroundProgram> {
        self.0?;
        WAITING.fetch_add(1, Ordering::SeqCst);
        Some(ForegroundProgram {
            command_line: self,
            pressed_before: PRESSED.load(Ordering::SeqCst),
            started: milliseconds(started),
            id,
        })
    }
}

/// A program that is being waited for in the foreground.
pub(crate) struct ForegroundProgram {
    command_line: Interruptible,
    pressed_before: u64,
    started: u64,
    id: Option<u32>,
}

impl ForegroundProgram {
    /// Whether Ctrl+C was pressed while the program was starting or soon after.
    fn is_early(&self) -> bool {
        // Between two looks of the shell, while it was starting the program.
        self.command_line.is_interrupted()
            || PRESSED_AT
                .load(Ordering::SeqCst)
                .checked_sub(self.started)
                .is_some_and(|after| u128::from(after) < YOUNG.as_millis())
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
    }

    /// Returns when the program has to be ended because it has missed Ctrl+C.
    pub(crate) async fn missed(&self) {
        loop {
            let mut press = std::pin::pin!(PRESS.notified());
            press.as_mut().enable();
            if self.is_missed() {
                break;
            }
            press.await;
        }
        let _ = tokio::task::spawn_blocking(|| std::thread::sleep(GRACE)).await;
    }

    /// Notes that the program ended, with status 130 or not.
    pub(crate) fn ended(self, interrupted: bool) {
        if self.command_line.is_interrupted() {
            return;
        }
        if self.is_early() {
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
