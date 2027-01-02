//! Which parts of an X11 picture are painted over besides our windows where they are now.
//!
//! - **A compositor** draws our windows later than the server moves them: one picture late always, and for a while longer
//!   when it lets a window fade or fly to the taskbar.
//! - **Without one** nobody cleans the place of a window that went. What it showed stays on the screen until the program
//!   below draws there, for ever if that one hangs. So the place stays grey until somebody has drawn all of it, and for a
//!   while in any case, as the first strokes need not be the whole picture.

use std::time::{Duration, Instant};

use myxterm_picture::Rect;

/// Longer than the movements of the usual desktops.
const LATE: Duration = Duration::from_millis(600);
/// More than these at once, and everything is hidden instead.
const MOST: usize = 256;
/// In so many pieces a place may be drawn. With more the rest counts as one.
const PIECES: usize = 64;

/// One of our windows at the top level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Area {
    pub window: u32,
    pub place: Rect,
    /// A menu or a tooltip: it fades where it is, and flies nowhere.
    pub popup: bool,
}

/// Where a window of ours was.
struct Left {
    place: Rect,
    /// So long all of it is hidden; `None`: only what is bare.
    until: Option<Instant>,
    /// What nobody has drawn since. Empty with a compositor: it keeps the pixels of each window apart.
    bare: Vec<Rect>,
    /// The programs there were asked to draw.
    asked: bool,
}

#[derive(Default)]
pub(crate) struct Linger {
    now: Vec<Area>,
    before: Vec<Left>,
    /// Everything: until then.
    all: Option<Instant>,
}

fn around(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let ((ax, ay), (bx, by)) = (a.ends(), b.ends());
    let side = |end: u32, from: u16| (end - u32::from(from)).min(u16::MAX.into()) as u16;
    Rect::new(x, y, side(ax.max(bx), x), side(ay.max(by), y))
}

/// What is left of `r` beside `gone`, in at most four pieces.
fn without(r: Rect, gone: Rect, out: &mut Vec<Rect>) {
    let gone = r.cut(gone);
    if gone.is_empty() {
        return out.push(r);
    }
    let ((right, bottom), (gone_right, gone_bottom)) = (r.ends(), gone.ends());
    let side = |end: u32, from: u32| end.saturating_sub(from) as u16;
    let pieces = [
        Rect::new(r.x, r.y, r.width, gone.y - r.y),
        Rect::new(r.x, gone_bottom as u16, r.width, side(bottom, gone_bottom)),
        Rect::new(r.x, gone.y, gone.x - r.x, gone.height),
        Rect::new(
            gone_right as u16,
            gone.y,
            side(right, gone_right),
            gone.height,
        ),
    ];
    out.extend(pieces.into_iter().filter(|p| !p.is_empty()));
}

/// The same places without those in `beside`, each pixel once. With more than `most` pieces it is one around all of them.
pub(crate) fn apart(places: &[Rect], beside: &[Rect], most: usize) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for r in places.iter().filter(|r| !r.is_empty()) {
        let mut pieces = vec![*r];
        for gone in beside.iter().chain(&out) {
            let mut rest = Vec::with_capacity(pieces.len() + 3);
            for p in &pieces {
                without(*p, *gone, &mut rest);
            }
            pieces = rest;
        }
        out.extend(pieces);
        if out.len() > most {
            return vec![places.iter().fold(*r, |w, r| around(w, *r))];
        }
    }
    out
}

impl Linger {
    /// What the server says now. `late`: a compositor draws the screen.
    pub fn set(&mut self, areas: Vec<Area>, late: bool, at: Instant) {
        let until = at + LATE;
        // A compositor came: nobody tells of strokes any more, and it draws everything itself.
        if late && self.before.iter().any(|l| !l.bare.is_empty()) {
            self.before.clear();
            self.all = Some(until);
        }
        let mut left = Vec::new();
        for old in &self.now {
            let new = areas.iter().find(|a| a.window == old.window);
            match new {
                Some(new) if new.place == old.place => {}
                Some(new) if late => left.push(around(old.place, new.place)),
                None if late && !old.popup => self.all = Some(until),
                _ => left.push(old.place),
            }
        }
        let known = |a: &Area| self.now.iter().any(|b| b.window == a.window);
        if late && areas.iter().any(|a| !a.popup && !known(a)) {
            self.all = Some(until);
        }
        self.now = areas;
        for place in left {
            self.leave(place, late, at);
        }
    }

    /// A window of ours was here, and isn't any more.
    pub fn leave(&mut self, place: Rect, late: bool, at: Instant) {
        if place.is_empty() {
            return;
        }
        let until = Some(at + LATE);
        // A window that is dragged leaves many: one is enough for each place.
        self.before.retain(|l| l.place.cut(place) != l.place);
        let mut place = place;
        if self.before.len() >= MOST {
            if late {
                self.all = until;
            }
            // One for all of them.
            place = (self.before.drain(..)).fold(place, |w, l| around(w, l.place));
        }
        let bare = if late { Vec::new() } else { vec![place] };
        self.before.push(Left {
            place,
            until,
            bare,
            asked: false,
        });
    }

    /// Nobody listened for a while. What was bare then counts as bare until somebody draws it now, and where the windows
    /// were is compared with where they are. `place`: where a place of that picture is in this one.
    pub fn again(&mut self, place: impl Fn(Rect) -> Rect, at: Instant) {
        for a in &mut self.now {
            a.place = place(a.place);
        }
        self.before.retain_mut(|l| {
            l.place = place(l.place);
            l.bare = l.bare.iter().map(|b| place(*b)).collect();
            l.bare.retain(|b| !b.is_empty());
            l.until = Some(at + LATE);
            l.asked = false;
            !l.place.is_empty()
        });
    }

    /// The server says that this window is gone. Without a compositor, in the order of what happened.
    pub fn gone(&mut self, window: u32, at: Instant) -> bool {
        let Some(i) = self.now.iter().position(|a| a.window == window) else {
            return false;
        };
        let old = self.now.swap_remove(i);
        self.leave(old.place, false, at);
        true
    }

    /// The same for one that lies somewhere else now.
    pub fn moved(&mut self, window: u32, place: Rect, at: Instant) -> bool {
        let Some(a) = self.now.iter_mut().find(|a| a.window == window) else {
            return false;
        };
        let old = std::mem::replace(&mut a.place, place);
        if old != place {
            self.leave(old, false, at);
        }
        true
    }

    /// Somebody drew here. If it was a window of ours that lies there now: its place is left when it goes.
    pub fn drawn(&mut self, place: Rect) {
        for l in &mut self.before {
            if !l.bare.iter().any(|b| b.touches(place)) {
                continue;
            }
            let mut rest = Vec::with_capacity(l.bare.len() + 3);
            for b in &l.bare {
                without(*b, place, &mut rest);
            }
            if rest.len() > PIECES {
                rest = vec![rest.iter().fold(rest[0], |w, r| around(w, *r))];
            }
            l.bare = rest;
        }
    }

    /// Where somebody must be asked to draw, once for each place: its time is up, and nobody did. He did it before we
    /// heard that the window was gone, or another window lay over ours there and has no reason to.
    pub fn ask(&mut self) -> Vec<Rect> {
        let due = |l: &&mut Left| l.until.is_none() && !l.asked && !l.bare.is_empty();
        let ask = |l: &mut Left| {
            l.asked = true;
            l.bare.iter().fold(l.bare[0], |w, b| around(w, *b))
        };
        self.before.iter_mut().filter(due).map(ask).collect()
    }

    /// Everything, for a while: the desktop draws small copies of windows somewhere.
    pub fn cover(&mut self, at: Instant) {
        self.all = Some(at + LATE);
    }

    /// Whether the time of something is up; [`Linger::hidden`] hides less then.
    pub fn over(&self, at: Instant) -> bool {
        let up = |t: Instant| t <= at;
        self.all.is_some_and(up) || self.before.iter().any(|l| l.until.is_some_and(up))
    }

    /// The parts to paint over.
    pub fn hidden(&mut self, at: Instant, whole: Rect) -> Vec<Rect> {
        self.all.take_if(|t| *t <= at);
        self.before.retain_mut(|l| {
            l.until.take_if(|t| *t <= at);
            l.until.is_some() || !l.bare.is_empty()
        });
        if self.all.is_some() {
            return vec![whole];
        }
        let mut all: Vec<Rect> = self.now.iter().map(|a| a.place).collect();
        for l in &self.before {
            match l.until {
                Some(_) => all.push(l.place),
                None => all.extend(&l.bare),
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: Rect = Rect {
        x: 0,
        y: 0,
        width: 100,
        height: 100,
    };

    fn area(window: u32, x: u16, popup: bool) -> Area {
        Area {
            window,
            place: Rect::new(x, 10, 20, 20),
            popup,
        }
    }

    /// Code review of 2 January 2027, M1.
    #[test]
    fn without_a_compositor_a_place_is_grey_until_it_is_drawn() {
        let (mut l, at) = (Linger::default(), Instant::now());
        let (first, second) = (Rect::new(0, 10, 20, 20), Rect::new(50, 10, 20, 20));
        l.set(vec![area(1, 0, false)], false, at);
        assert_eq!(l.hidden(at, WHOLE), [first]);
        assert!(l.moved(1, second, at));
        let hides = |l: &mut Linger, at, place: Rect| {
            let all = l.hidden(at, WHOLE);
            (place.x..place.x + place.width).all(|x| {
                let one = Rect::new(x, place.y, 1, place.height);
                all.iter().any(|r| r.cut(one) == one)
            })
        };
        assert!(hides(&mut l, at, first) && hides(&mut l, at, second));
        // Time alone doesn't clean it, and nothing wakes for it.
        let hour = at + Duration::from_secs(3600);
        assert!(hides(&mut l, hour, first));
        assert!(!l.over(hour));
        assert_eq!(l.ask(), [first]);
        assert_eq!(l.ask(), []);
        // Half of it is drawn.
        l.drawn(Rect::new(0, 0, 10, 100));
        assert_eq!(l.hidden(hour, WHOLE), [second, Rect::new(10, 10, 10, 20)]);
        l.drawn(WHOLE);
        assert_eq!(l.hidden(hour, WHOLE), [second]);
        // Drawn at once: for a while still.
        assert!(l.gone(1, hour));
        l.drawn(WHOLE);
        assert!(hides(&mut l, hour, second));
        assert!(l.over(hour + LATE));
        assert_eq!(l.hidden(hour + LATE, WHOLE), []);
        // The list of windows alone says it, too.
        l.set(vec![area(1, 0, false)], false, hour);
        l.set(Vec::new(), false, hour);
        assert!(hides(&mut l, hour + LATE, first));
        assert!(!l.gone(1, hour) && !l.moved(1, first, hour));
    }

    /// Release review of 2 January 2027, S1: a new connection to the server, perhaps with the monitor somewhere else.
    #[test]
    fn what_is_bare_is_not_forgotten() {
        let (mut l, at) = (Linger::default(), Instant::now());
        l.set(vec![area(1, 0, false), area(2, 50, false)], false, at);
        assert!(l.gone(1, at));
        l.drawn(Rect::new(0, 0, 10, 100));
        let hour = at + Duration::from_secs(3600);
        l.hidden(hour, WHOLE);
        assert_eq!(l.ask().len(), 1);
        l.again(|r| Rect::new(r.x + 5, r.y, r.width, r.height), hour);
        // Number 2 went meanwhile.
        l.set(Vec::new(), false, hour);
        let later = hour + LATE;
        let (first, second) = (Rect::new(15, 10, 10, 20), Rect::new(55, 10, 20, 20));
        assert_eq!(l.hidden(later, WHOLE), [first, second]);
        // The programs are asked again: one of them may have drawn while nobody listened.
        assert_eq!(l.ask(), [first, second]);
        // Outside of the monitor now.
        l.again(|_| Rect::default(), later);
        assert_eq!(l.hidden(later, WHOLE), []);
    }

    #[test]
    fn a_compositor_that_comes_later_cleans_everything() {
        let (mut l, at) = (Linger::default(), Instant::now());
        l.leave(Rect::new(0, 10, 20, 20), false, at);
        l.set(Vec::new(), true, at);
        assert_eq!(l.hidden(at, WHOLE), [WHOLE]);
        assert_eq!(l.hidden(at + LATE, WHOLE), []);
    }

    #[test]
    fn what_is_left_beside_a_piece() {
        let r = Rect::new(10, 10, 10, 10);
        let rest = |gone| {
            let mut out = Vec::new();
            without(r, gone, &mut out);
            out
        };
        assert_eq!(rest(Rect::new(0, 0, 10, 10)), [r]);
        assert_eq!(rest(WHOLE), []);
        let hole = rest(Rect::new(12, 13, 2, 2));
        assert_eq!(hole.iter().map(|p| p.area()).sum::<u64>(), 100 - 4);
        for (i, a) in hole.iter().enumerate() {
            assert!(hole[i + 1..].iter().all(|b| !a.touches(*b)), "{hole:?}");
        }
        // To the last column there can be.
        let wide = Rect::new(u16::MAX - 5, 0, 5, 5);
        let mut out = Vec::new();
        without(wide, Rect::new(u16::MAX - 5, 0, 5, 2), &mut out);
        assert_eq!(out, [Rect::new(u16::MAX - 5, 2, 5, 3)]);
    }

    #[test]
    fn each_pixel_once() {
        // A window that is dragged: its places lie one over the other.
        let way: Vec<Rect> = (0..40).map(|i| Rect::new(i, 0, 50, 50)).collect();
        let pieces = apart(&way, &[], 64);
        assert_eq!(pieces.iter().map(|p| p.area()).sum::<u64>(), 89 * 50);
        for (i, a) in pieces.iter().enumerate() {
            assert!(pieces[i + 1..].iter().all(|b| !a.touches(*b)));
        }
        let hidden = Rect::new(0, 0, 60, 50);
        assert_eq!(apart(&pieces, &[hidden], 64).len(), 29);
        assert_eq!(apart(&way, &way, 64), []);
        // Too many: one around them, never less.
        assert_eq!(apart(&way, &[hidden], 8), [Rect::new(0, 0, 89, 50)]);
    }

    #[test]
    fn many_small_strokes_stay_few_pieces() {
        let (mut l, at) = (Linger::default(), Instant::now());
        l.leave(WHOLE, false, at);
        for i in 0..2000u16 {
            l.drawn(Rect::new(i * 7 % 100, i * 13 % 100, 1, 1));
            assert!(l.before[0].bare.len() <= PIECES);
        }
    }

    #[test]
    fn a_window_that_comes_or_goes_hides_everything_for_a_while() {
        let (mut l, at) = (Linger::default(), Instant::now());
        l.set(vec![area(1, 0, false)], true, at);
        assert_eq!(l.hidden(at, WHOLE), [WHOLE]);
        assert!(!l.over(at));
        let later = at + LATE;
        assert!(l.over(later));
        assert_eq!(l.hidden(later, WHOLE), [Rect::new(0, 10, 20, 20)]);
        assert!(!l.over(later));
        l.set(Vec::new(), true, later);
        assert_eq!(l.hidden(later, WHOLE), [WHOLE]);
        assert_eq!(l.hidden(later + LATE, WHOLE), []);
    }

    #[test]
    fn a_moved_window_leaves_its_way_hidden() {
        let (mut l, at) = (Linger::default(), Instant::now());
        l.set(vec![area(1, 0, false)], true, at);
        let at = at + LATE;
        assert_eq!(l.hidden(at, WHOLE).len(), 1);
        l.set(vec![area(1, 50, false)], true, at);
        let way = Rect::new(0, 10, 70, 20);
        assert_eq!(l.hidden(at, WHOLE), [Rect::new(50, 10, 20, 20), way]);
        // A menu fades in its place, and the rest stays to be seen.
        l.set(vec![area(1, 50, false), area(2, 80, true)], true, at);
        l.set(vec![area(1, 50, false)], true, at);
        let menu = Rect::new(80, 10, 20, 20);
        assert_eq!(l.hidden(at, WHOLE)[1..], [way, menu]);
        assert_eq!(l.hidden(at + LATE, WHOLE), [Rect::new(50, 10, 20, 20)]);
    }

    #[test]
    fn a_cover_ends_by_itself() {
        let (mut l, at) = (Linger::default(), Instant::now());
        l.cover(at);
        assert_eq!(l.hidden(at, WHOLE), [WHOLE]);
        assert!(l.over(at + LATE));
        assert_eq!(l.hidden(at + LATE, WHOLE), []);
    }

    #[test]
    fn it_stays_small() {
        for late in [false, true] {
            let (mut l, at) = (Linger::default(), Instant::now());
            for i in 0..1000 {
                l.leave(Rect::new(i % 40, i / 40, 30, 30), late, at);
                assert!(l.before.len() <= MOST);
            }
            // Nothing is forgotten.
            let all = l.hidden(at, WHOLE);
            let hides = |r: Rect| all.iter().any(|a| a.cut(r) == r);
            assert!((0..1000).all(|i| hides(Rect::new(i % 40, i / 40, 30, 30))));
        }
    }
}
