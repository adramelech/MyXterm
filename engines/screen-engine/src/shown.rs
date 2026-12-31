//! The picture as guests see it: the last one of the screen, or grey. One lock around it and around what each guest
//! still has to get, so that a guest's update always fits the picture it is made from.
//!
//! Grey is made here and nowhere else. While it is grey nothing of the screen gets in; afterwards the whole screen is
//! taken anew.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use myxterm_picture::{Board, Damage, Move, Placed, Pointer, Rect};
use myxterm_rfb_server::{Guest, Scene};
use myxterm_screen::Picture;
use tokio::sync::Notify;

const GREY: [u8; 3] = [0x60; 3];
/// The connection can't go on: the guest isn't known any more, or its picture can't be packed.
#[derive(Debug)]
pub struct Over;

/// So much is made ready for a guest at once.
const ENOUGH: usize = 64 * 1024;
/// And so many pieces, however small they pack: a key of one guest doesn't wait for the picture of another.
const PIECES: usize = 32;

struct One {
    id: u64,
    guest: Guest,
    news: Arc<Notify>,
}

pub struct Shown {
    board: Board,
    damage: Damage,
    pointer: Option<Pointer>,
    at: Option<(i32, i32)>,
    grey: bool,
    /// The board isn't the screen: the next picture is taken as a whole.
    stale: bool,
    guests: Vec<One>,
    rects: Vec<Rect>,
    moves: Vec<Move>,
}

fn all(board: &Board) -> Rect {
    let (w, h) = board.size();
    Rect::new(0, 0, w, h)
}

impl Shown {
    /// `None` for a size no picture may have.
    pub fn new(width: u16, height: u16) -> Option<Shown> {
        let mut shown = Shown {
            board: Board::new(width, height)?,
            damage: Damage::new(width, height)?,
            pointer: None,
            at: None,
            grey: false,
            stale: true,
            guests: Vec::new(),
            rects: Vec::new(),
            moves: Vec::new(),
        };
        // A guest that is here before the first picture sees grey, not black.
        shown.cover();
        Some(shown)
    }

    pub fn size(&self) -> (u16, u16) {
        self.board.size()
    }

    fn cover(&mut self) {
        self.damage.clear();
        let r = all(&self.board);
        self.board.cover(r, GREY, &mut self.damage);
        self.pointer = None;
        self.stale = true;
        for one in &mut self.guests {
            one.guest.changed(&[], &self.damage);
            one.guest.pointer(None);
            one.news.notify_one();
        }
    }

    pub fn grey(&mut self, on: bool) {
        if on && !self.grey {
            self.cover();
        }
        self.grey = on;
    }

    /// Whether there was no picture of the screen yet, or not since it was grey.
    pub fn stale(&self) -> bool {
        self.stale
    }

    pub fn resize(&mut self, width: u16, height: u16) -> bool {
        let (Some(board), Some(damage)) = (Board::new(width, height), Damage::new(width, height))
        else {
            return false;
        };
        (self.board, self.damage) = (board, damage);
        for one in &mut self.guests {
            one.guest.resized(width, height);
        }
        self.cover();
        true
    }

    /// Takes over what is new in `p`.
    pub fn publish(&mut self, p: &mut Picture) {
        if self.grey || p.board.size() != self.board.size() {
            return;
        }
        let whole = all(&self.board);
        let first = std::mem::take(&mut self.stale);
        self.rects.clear();
        self.moves.clear();
        self.damage.clear();
        if first {
            self.rects.push(whole);
        } else {
            for m in &p.moves {
                if self.board.moved(m) {
                    self.moves.push(*m);
                }
            }
            p.damage.take(whole, &mut self.rects);
        }
        self.board
            .take(&p.board.view(), &self.rects, &mut self.damage);
        let pointed = first || p.pointed;
        if pointed {
            self.pointer.clone_from(&p.pointer);
            self.at = p.at;
        }
        let placed = placed(&self.pointer, self.at);
        for one in &mut self.guests {
            one.guest.changed(&self.moves, &self.damage);
            if pointed {
                one.guest.pointer(placed);
            }
            one.news.notify_one();
        }
    }

    /// A guest that was let in, and what wakes it. Its size is that of the screen now.
    pub fn join(&mut self, id: u64) -> Option<(Arc<Notify>, (u16, u16))> {
        let (w, h) = self.size();
        let mut guest = Guest::new(w, h)?;
        guest.pointer(placed(&self.pointer, self.at));
        let news = Arc::new(Notify::new());
        self.guests.push(One {
            id,
            guest,
            news: Arc::clone(&news),
        });
        Some((news, (w, h)))
    }

    pub fn leave(&mut self, id: u64) {
        self.guests.retain(|g| g.id != id);
    }

    /// Does something with a guest's own state.
    pub fn of(&mut self, id: u64, f: impl FnOnce(&mut Guest)) {
        if let Some(one) = self.guests.iter_mut().find(|g| g.id == id) {
            f(&mut one.guest);
        }
    }

    /// Appends what comes next for this guest. An error: its connection ends.
    pub fn next(&mut self, id: u64, out: &mut Vec<u8>) -> Result<(), Over> {
        let one = self.guests.iter_mut().find(|g| g.id == id).ok_or(Over)?;
        let scene = Scene {
            view: self.board.view(),
            pointer: placed(&self.pointer, self.at),
        };
        let mut more = one.guest.begin(out).map_err(|_| Over)?;
        for _ in 0..PIECES {
            if !more || out.len() >= ENOUGH {
                break;
            }
            more = one.guest.piece(&scene, out).map_err(|_| Over)?;
        }
        Ok(())
    }
}

fn placed(pointer: &Option<Pointer>, at: Option<(i32, i32)>) -> Option<Placed<'_>> {
    let (pointer, (x, y)) = (pointer.as_ref()?, at?);
    Some(Placed { pointer, x, y })
}

pub type Shared = Arc<Mutex<Shown>>;

pub fn lock(shown: &Mutex<Shown>) -> MutexGuard<'_, Shown> {
    shown.lock().unwrap_or_else(PoisonError::into_inner)
}
