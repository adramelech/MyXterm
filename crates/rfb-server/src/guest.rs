//! One guest: what has changed since its last picture, what it asked for, and its next update.
//!
//! The guest pulls: nothing is sent before it asks, and one answer is given for each question, so at most one picture
//! is on its way. What changes meanwhile is only marked. A slow guest gets fewer pictures, never a queue.
//!
//! An update comes in pieces ([`Guest::begin`], then [`Guest::piece`] until it says it was the last), each at most
//! 64 rows high, so that the bytes waiting for a guest stay few whatever the screen's size.
//!
//! **Moved pixels.** A guest moves its own pixels (CopyRect), which may be older than ours. So a move is passed on only
//! if the guest's pixels at its source are right by then: not marked as changed, not under the pointer that was drawn
//! over them, and with no update under way. Otherwise the target is marked, and its pixels are sent.

use crate::encode::{Tile, head, hextile, raw, zrle::Zrle};
use crate::pixels::Format;
use crate::reader::{Pixels, Request, Wants};
use myxterm_picture::{Damage, Move, Placed, Rect, View};
use myxterm_rfb::messages::encoding;

/// Moves waiting for one update. Their area together is at most the screen's.
const MAX_MOVES: usize = 64;

/// What is to be seen: the screen, and the pointer if it is on it.
#[derive(Clone, Copy)]
pub struct Scene<'a> {
    pub view: View<'a>,
    pub pointer: Option<Placed<'a>>,
}

/// Something is wrong with us, not with the guest: its connection ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

pub struct Guest {
    /// The size the guest's own picture has.
    width: u16,
    height: u16,
    screen: (u16, u16),
    wants: Wants,
    format: Box<Format>,
    /// What it asked for while an update was under way.
    next_wants: Option<Wants>,
    next_format: Option<Box<Format>>,
    table_due: bool,
    asked: Option<Request>,
    damage: Damage,
    moves: Vec<Move>,
    moved: u64,
    /// The corners of the pointer as it is drawn in the guest's picture, or will be when all marked tiles are sent.
    pointer: Option<(i32, i32, i32, i32)>,
    /// The update under way.
    parts: Vec<Rect>,
    sent: usize,
    pixels: Pixels,
    tile: Tile,
    /// Made when a guest first needs it (about 300 KB), then kept: the stream must go on.
    zrle: Option<Zrle>,
}

impl Guest {
    /// A guest that was told a screen of this size and [`Format::native`]. Everything counts as changed.
    pub fn new(width: u16, height: u16) -> Option<Guest> {
        let mut damage = Damage::new(width, height)?;
        damage.all();
        let most = damage.most();
        Some(Guest {
            width,
            height,
            screen: (width, height),
            wants: Wants::default(),
            format: Box::new(Format::native()),
            next_wants: None,
            next_format: None,
            table_due: false,
            asked: None,
            damage,
            moves: Vec::with_capacity(MAX_MOVES),
            moved: 0,
            pointer: None,
            parts: Vec::with_capacity(most),
            sent: 0,
            pixels: Pixels::Raw,
            tile: Tile::new(),
            zrle: None,
        })
    }

    /// The size of the guest's own picture: what its pointer's places are measured in.
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    fn whole(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    fn sending(&self) -> bool {
        self.sent < self.parts.len()
    }

    pub fn wants(&mut self, wants: Wants) {
        if !wants.copy {
            for m in self.moves.drain(..) {
                self.damage.mark(m.to);
            }
            self.moved = 0;
        }
        self.next_wants = Some(wants);
    }

    pub fn format(&mut self, format: Box<Format>) {
        self.next_format = Some(format);
    }

    /// The guest asks for a picture. A second question before the answer joins the first.
    pub fn ask(&mut self, r: Request) {
        let area = r.area.cut(self.whole());
        if r.whole {
            self.damage.mark(area);
        }
        self.asked = Some(match self.asked {
            Some(first) if first.area != area => Request {
                whole: first.whole || r.whole,
                area: self.whole(),
            },
            first => Request {
                whole: r.whole || first.is_some_and(|f| f.whole),
                area,
            },
        });
    }

    /// The screen changed: first these pixels moved, then those tiles got new ones.
    pub fn changed(&mut self, moves: &[Move], damage: &Damage) {
        for m in moves {
            self.moved_one(*m);
        }
        self.damage.merge(damage);
    }

    fn moved_one(&mut self, m: Move) {
        let whole = self.whole();
        if m.to.is_empty() || m.from() == m.to {
            return;
        }
        let area = self.moved.saturating_add(m.to.area());
        let good = self.wants.copy
            && self.next_wants.is_none_or(|w| w.copy)
            && !self.sending()
            && (self.width, self.height) == self.screen
            && self.moves.len() < MAX_MOVES
            && area <= whole.area()
            && m.to.inside(self.width, self.height)
            && m.from().inside(self.width, self.height)
            && !self.damage.touches(m.from())
            && !self.pointed().touches(m.from());
        if !good {
            self.damage.mark(m.to);
            return;
        }
        self.moves.push(m);
        self.moved = area;
        let pointed = self.pointed();
        if pointed.touches(m.to) {
            // The guest's pixels now lie over the pointer.
            self.damage.mark(pointed);
        }
    }

    fn pointed(&self) -> Rect {
        self.pointer.map_or(Rect::default(), |at| {
            Rect::from_corners(at, self.width, self.height)
        })
    }

    /// The pointer moved, looks different or is gone. To be told before [`Guest::piece`] draws it there.
    pub fn pointer(&mut self, now: Option<Placed<'_>>) {
        self.damage.mark(self.pointed());
        self.pointer = now.map(|p| p.corners());
        self.damage.mark(self.pointed());
    }

    /// The screen has a new size. A guest that can't follow keeps its own: it sees a part, or grey beyond the edge.
    pub fn resized(&mut self, width: u16, height: u16) {
        self.screen = (width, height);
        self.moves.clear();
        self.moved = 0;
        self.damage.all();
    }

    fn resize_due(&self) -> bool {
        self.next_wants.unwrap_or(self.wants).resize && self.screen != (self.width, self.height)
    }

    /// Whether [`Guest::begin`] would send something: the guest has asked, and there is an answer.
    pub fn ready(&self) -> bool {
        !self.sending()
            && self.asked.is_some_and(|r| {
                r.whole
                    || self.resize_due()
                    || !self.moves.is_empty()
                    || self.damage.touches(r.area)
            })
    }

    /// Writes the beginning of an update. `true` when pieces follow ([`Guest::piece`]).
    pub fn begin(&mut self, out: &mut Vec<u8>) -> Result<bool, Broken> {
        if !self.ready() {
            return Ok(self.sending());
        }
        let Some(asked) = self.asked.take() else {
            return Ok(false);
        };
        if let Some(w) = self.next_wants.take() {
            self.wants = w;
        }
        if let Some(f) = self.next_format.take() {
            self.table_due = f.needs_table();
            self.format = f;
        }
        if std::mem::take(&mut self.table_due) {
            Format::table(out);
        }
        if self.resize_due() {
            return self.follow(out);
        }
        self.pixels = self.wants.pixels.unwrap_or_default();
        self.parts.clear();
        self.sent = 0;
        self.damage.take(asked.area, &mut self.parts);
        let count = self.moves.len().saturating_add(self.parts.len());
        let count = u16::try_from(count).map_err(|_| Broken)?;
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&count.to_be_bytes());
        for m in &self.moves {
            head(m.to, encoding::COPY_RECT, out);
            out.extend_from_slice(&m.x.to_be_bytes());
            out.extend_from_slice(&m.y.to_be_bytes());
        }
        self.moves.clear();
        self.moved = 0;
        Ok(self.sending())
    }

    /// The new size, in an update of its own. The guest asks for the new picture next.
    fn follow(&mut self, out: &mut Vec<u8>) -> Result<bool, Broken> {
        (self.width, self.height) = self.screen;
        self.damage = Damage::new(self.width, self.height).ok_or(Broken)?;
        self.damage.all();
        self.parts = Vec::with_capacity(self.damage.most());
        self.sent = 0;
        out.extend_from_slice(&[0, 0, 0, 1]);
        head(self.whole(), encoding::DESKTOP_SIZE, out);
        Ok(false)
    }

    /// Appends the next piece of the update, from the picture as it is now. `true` when more follow.
    pub fn piece(&mut self, scene: &Scene<'_>, out: &mut Vec<u8>) -> Result<bool, Broken> {
        let Some(r) = self.parts.get(self.sent).copied() else {
            return Ok(false);
        };
        self.sent = self.sent.saturating_add(1);
        let (view, pointer, format) = (&scene.view, scene.pointer.as_ref(), &*self.format);
        match self.pixels {
            Pixels::Raw => {
                head(r, encoding::RAW, out);
                raw::encode(&mut self.tile, view, pointer, r, format, out);
            }
            Pixels::Hextile => {
                head(r, encoding::HEXTILE, out);
                hextile::encode(&mut self.tile, view, pointer, r, format, out);
            }
            Pixels::Zrle => {
                head(r, encoding::ZRLE, out);
                self.zrle
                    .get_or_insert_with(Zrle::new)
                    .encode(&mut self.tile, view, pointer, r, format, out)
                    .map_err(|_| Broken)?;
            }
        }
        Ok(self.sending())
    }
}
