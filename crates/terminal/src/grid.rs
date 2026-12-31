//! A terminal whose size and replies belong to the other end (TERM-113): tmux decides how large a pane is, and answers
//! a program's questions itself.

use crate::long_lines::{self, LongLines};
use crate::{Listener, Size, feed};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The size of a session's grid, and who sets it.
pub(crate) struct SizeCell {
    packed: AtomicU64,
    remote: AtomicBool,
}

impl SizeCell {
    pub(crate) fn new(size: Size) -> Arc<SizeCell> {
        let c = SizeCell {
            packed: AtomicU64::new(0),
            remote: AtomicBool::new(false),
        };
        c.set(size);
        Arc::new(c)
    }

    pub(crate) fn get(&self) -> Size {
        let [a, b, c, d, e, f, g, h] = self.packed.load(Ordering::Acquire).to_le_bytes();
        let n = |a, b| u16::from_le_bytes([a, b]);
        Size {
            cols: n(a, b),
            rows: n(c, d),
            cell_width: n(e, f),
            cell_height: n(g, h),
        }
    }

    pub(crate) fn set(&self, s: Size) {
        let ([a, b], [c, d]) = (s.cols.to_le_bytes(), s.rows.to_le_bytes());
        let ([e, f], [g, h]) = (s.cell_width.to_le_bytes(), s.cell_height.to_le_bytes());
        let v = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
        self.packed.store(v, Ordering::Release);
    }

    /// From now on the stream decides the size.
    pub(crate) fn take_over(&self) {
        self.remote.store(true, Ordering::Release);
    }

    pub(crate) fn remote(&self) -> bool {
        self.remote.load(Ordering::Acquire)
    }
}

/// The largest grid the other end can ask for. A wrong or hostile number must not cost more than one pane.
pub const MAX_COLS: u16 = 1000;
pub const MAX_ROWS: u16 = 500;

/// The view's side of a new size. `false`: the stream has taken the size over, it stays as it is.
pub(crate) fn from_view(
    term: &FairMutex<Term<Listener>>,
    long: &LongLines,
    cell: &SizeCell,
    size: Size,
) -> bool {
    let mut t = term.lock();
    if cell.remote() {
        return false;
    }
    cell.set(size);
    apply(&mut t, long, size);
    true
}

pub(crate) fn apply(t: &mut Term<Listener>, long: &LongLines, size: Size) {
    let kept = (long.active(t.mode())).then(|| long_lines::before_resize(t, &mut long.state()));
    t.resize(size);
    feed::drop_blank_history(t);
    if let Some(kept) = kept {
        long_lines::after_resize(t, &mut long.state(), &kept);
    }
}

/// The grid as its stream sees it ([`crate::StreamControl::grid`]). Used from the stream's `read`, a change takes
/// effect exactly between the bytes before and after it.
pub struct Grid {
    pub(crate) term: Arc<FairMutex<Term<Listener>>>,
    pub(crate) long: Arc<LongLines>,
    pub(crate) size: Arc<SizeCell>,
    pub(crate) output: Arc<AtomicBool>,
    pub(crate) quiet: Arc<AtomicBool>,
    pub(crate) listener: Listener,
}

impl Grid {
    /// From now on the stream decides the size: [`crate::Session::resize`] has no effect any more.
    pub fn resize(&self, cols: u16, rows: u16) {
        let mut t = self.term.lock();
        self.size.take_over();
        let old = self.size.get();
        let size = Size {
            cols: cols.clamp(2, MAX_COLS),
            rows: rows.clamp(1, MAX_ROWS),
            ..old
        };
        if size != old {
            self.size.set(size);
            apply(&mut t, &self.long, size);
            self.output.store(true, Ordering::Relaxed);
        }
    }

    /// Keeps at most `lines` of scrollback (never more than [`crate::SCROLLBACK_LINES`]); the oldest ones go at once.
    pub fn keep(&self, lines: usize) {
        let lines = lines.min(crate::SCROLLBACK_LINES);
        let mut t = self.term.lock();
        let mut long = self.long.state();
        if long.limit() == lines {
            return;
        }
        long.set_limit(lines);
        if t.grid().history_size() > lines {
            t.selection = None;
        }
        // The only thing the sessions' own settings differ in from the engine's.
        t.set_options(Config {
            scrolling_history: lines,
            ..Config::default()
        });
        self.output.store(true, Ordering::Relaxed);
    }

    /// The terminal's own replies (DSR, DA, …) stay here: the other end gives them.
    pub fn no_replies(&self) {
        self.quiet.store(true, Ordering::Relaxed);
    }
}
