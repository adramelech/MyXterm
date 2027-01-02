//! Which parts of an X11 picture are painted over, while a compositor draws our windows later than the server moves them:
//! one picture late always, and for a while longer when it lets a window fade or fly to the taskbar.

use std::time::{Duration, Instant};

use myxterm_picture::Rect;

/// Longer than the movements of the usual desktops.
const LATE: Duration = Duration::from_millis(600);
/// More than these at once, and everything is hidden instead.
const MOST: usize = 256;

/// One of our windows at the top level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Area {
    pub window: u32,
    pub place: Rect,
    /// A menu or a tooltip: it fades where it is, and flies nowhere.
    pub popup: bool,
}

#[derive(Default)]
pub(crate) struct Linger {
    now: Vec<Area>,
    before: Vec<(Rect, Instant)>,
    /// A window came or went: it can be anywhere until then.
    all: Option<Instant>,
}

fn around(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let ((ax, ay), (bx, by)) = (a.ends(), b.ends());
    let side = |end: u32, from: u16| (end - u32::from(from)).min(u16::MAX.into()) as u16;
    Rect::new(x, y, side(ax.max(bx), x), side(ay.max(by), y))
}

impl Linger {
    /// What the server says now. `late`: a compositor draws the screen.
    pub fn set(&mut self, areas: Vec<Area>, late: bool, at: Instant) {
        let until = at + LATE;
        if late {
            let missing = |from: &[Area], a: &Area| !from.iter().any(|b| b.window == a.window);
            for old in &self.now {
                match areas.iter().find(|a| a.window == old.window) {
                    Some(new) if new.place == old.place => {}
                    Some(new) => self.before.push((around(old.place, new.place), until)),
                    None if old.popup => self.before.push((old.place, until)),
                    None => self.all = Some(until),
                }
            }
            if areas.iter().any(|a| !a.popup && missing(&self.now, a)) {
                self.all = Some(until);
            }
            if self.before.len() > MOST {
                self.all = Some(until);
                self.before.clear();
            }
        } else {
            self.before.clear();
            self.all = None;
        }
        self.now = areas;
    }

    /// Everything, for a while: the desktop draws small copies of windows somewhere.
    pub fn cover(&mut self, at: Instant) {
        self.all = Some(at + LATE);
    }

    /// Whether something was kept and its time is up.
    pub fn over(&self, at: Instant) -> bool {
        self.all.is_some_and(|t| t <= at) || self.before.iter().any(|(_, t)| *t <= at)
    }

    /// The parts to paint over.
    pub fn hidden(&mut self, at: Instant, whole: Rect) -> Vec<Rect> {
        self.all.take_if(|t| *t <= at);
        self.before.retain(|(_, t)| *t > at);
        if self.all.is_some() {
            return vec![whole];
        }
        let now = self.now.iter().map(|a| a.place);
        now.chain(self.before.iter().map(|(r, _)| *r)).collect()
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

    #[test]
    fn without_a_compositor_places_are_exact() {
        let (mut l, at) = (Linger::default(), Instant::now());
        l.set(vec![area(1, 0, false)], false, at);
        l.set(vec![area(1, 50, false)], false, at);
        assert_eq!(l.hidden(at, WHOLE), [Rect::new(50, 10, 20, 20)]);
        l.set(Vec::new(), false, at);
        assert_eq!(l.hidden(at, WHOLE), []);
        assert!(!l.over(at + LATE));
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
        let (mut l, at) = (Linger::default(), Instant::now());
        l.set(vec![area(1, 0, true)], true, at);
        for i in 0..1000 {
            l.set(vec![area(1, i % 50 + 1, true)], true, at);
            assert!(l.before.len() <= MOST);
        }
        assert_eq!(l.hidden(at, WHOLE), [WHOLE]);
    }
}
