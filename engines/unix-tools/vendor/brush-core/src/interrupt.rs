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
//!
//! "Ends" means: each pipeline that starts or finishes afterwards reports status 130 and leaves the
//! function or script around it. Background lists never look.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// How often Ctrl+C was pressed.
static PRESSED: AtomicU64 = AtomicU64::new(0);
/// How often a command line was to end because of it.
static STOPS: AtomicU64 = AtomicU64::new(0);
/// How many foreground programs are being waited for.
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// `ExitStatus::code` of a program that ended through Ctrl+C (`STATUS_CONTROL_C_EXIT`).
pub(crate) const CONTROL_C_EXIT: i32 = 0xC000_013A_u32.cast_signed();

/// Reports one press of Ctrl+C. Called on a thread of its own by the console handler.
pub fn pressed() {
    PRESSED.fetch_add(1, Ordering::SeqCst);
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
        self.0.is_some_and(|start| start != STOPS.load(Ordering::SeqCst))
    }

    /// Notes that a program is about to be waited for in the foreground.
    pub(crate) fn wait_for_program(self) -> Option<ForegroundProgram> {
        self.0?;
        WAITING.fetch_add(1, Ordering::SeqCst);
        Some(ForegroundProgram {
            command_line: self,
            pressed_before: PRESSED.load(Ordering::SeqCst),
        })
    }
}

/// A program that is being waited for in the foreground.
pub(crate) struct ForegroundProgram {
    command_line: Interruptible,
    pressed_before: u64,
}

impl ForegroundProgram {
    /// Notes that the program ended, with status 130 or not.
    pub(crate) fn ended(self, interrupted: bool) {
        if !interrupted || self.command_line.is_interrupted() {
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
