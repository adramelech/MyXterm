//! One remote desktop on several monitors (PROTO-105): how this computer's monitors become the remote computer's, and
//! which remote pixel is under a point here. Sent with [`Command::Monitors`](crate::proto::Command::Monitors).
//!
//! The rules of a layout (MS-RDPEDISP 2.2.2.2): the main monitor is at 0,0, none overlaps another, each touches another.
//! This computer's own arrangement can break them: monitors of different scales have other sizes in pixels than on the
//! desk, and one between two others may be left out. So [`Layout::of`] puts every monitor against its nearest
//! neighbour, on the side where it stands.

use crate::framebuffer::Rect;
use crate::proto::{MAX_HEIGHT, MAX_PIXELS, MAX_WIDTH, valid_size};

/// Most monitors of one session (MS-RDPBCGR 2.2.1.3.6).
pub const MAX_MONITORS: usize = 16;

/// A part of this computer's desktop, in one unit for all its monitors (points on macOS, pixels on Windows).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Free space between two areas, across and down; 0 where they overlap or touch.
    fn gaps(&self, o: &Area) -> (f32, f32) {
        let gap = |a: f32, a_end: f32, b: f32, b_end: f32| (b - a_end).max(a - b_end).max(0.0);
        (
            gap(self.x, self.right(), o.x, o.right()),
            gap(self.y, self.bottom(), o.y, o.bottom()),
        )
    }

    /// The length of the edge two areas share, or would if they were pushed together.
    fn shared(&self, o: &Area) -> f32 {
        let along = |a: f32, a_end: f32, b: f32, b_end: f32| (a_end.min(b_end) - a.max(b)).max(0.0);
        along(self.x, self.right(), o.x, o.right()).max(along(
            self.y,
            self.bottom(),
            o.y,
            o.bottom(),
        ))
    }

    /// From a point to this area: 0 on it. An edge that two areas share belongs to the one it begins.
    fn distance(&self, x: f32, y: f32) -> f32 {
        let dx = (self.x - x).max(x - self.right()).max(0.0);
        let dy = (self.y - y).max(y - self.bottom()).max(0.0);
        let beyond = x >= self.right() || y >= self.bottom();
        let least = if beyond { f32::MIN_POSITIVE } else { 0.0 };
        dx.hypot(dy).max(least)
    }
}

/// A monitor of this computer that shows a part of the remote desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Local {
    /// The whole monitor.
    pub screen: Area,
    /// The size the remote draws for it ([`valid_size`]), and at which scale in percent.
    pub pixels: (u16, u16),
    pub scale: u16,
    pub primary: bool,
}

/// A monitor of the remote desktop. The one at 0,0 is the main one; others may have negative positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub w: u16,
    pub h: u16,
    pub scale: u16,
}

impl Monitor {
    fn right(&self) -> i32 {
        self.x + i32::from(self.w)
    }

    fn bottom(&self) -> i32 {
        self.y + i32::from(self.h)
    }

    fn overlaps(&self, o: &Monitor) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }

    /// At least at one point, and without overlapping.
    fn touches(&self, o: &Monitor) -> bool {
        !self.overlaps(o)
            && self.x <= o.right()
            && o.x <= self.right()
            && self.y <= o.bottom()
            && o.y <= self.bottom()
    }

    pub fn is_primary(&self) -> bool {
        (self.x, self.y) == (0, 0)
    }
}

/// Why there is no layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Fewer than one or more than [`MAX_MONITORS`].
    Count,
    /// Together larger than a desktop may be ([`MAX_WIDTH`], [`MAX_HEIGHT`], [`MAX_PIXELS`]).
    TooLarge,
    /// Not a layout a server accepts.
    Rules,
}

/// The monitors of the remote desktop, checked, in the order of the local ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    monitors: Vec<Monitor>,
    left: i32,
    top: i32,
    size: (u16, u16),
}

#[derive(Clone, Copy)]
enum Side {
    Right,
    Left,
    Below,
    Above,
}

fn side(of: &Area, to: &Area) -> Side {
    let (across, down) = to.gaps(of);
    // Beside each other when only the columns differ; for a diagonal the larger gap counts.
    let columns_differ = of.x >= to.right() || to.x >= of.right();
    let rows_differ = of.y >= to.bottom() || to.y >= of.bottom();
    let beside = match (columns_differ, rows_differ) {
        (true, false) => true,
        (false, true) => false,
        _ => across >= down,
    };
    match (beside, of.x >= to.x, of.y >= to.y) {
        (true, true, _) => Side::Right,
        (true, false, _) => Side::Left,
        (false, _, true) => Side::Below,
        (false, _, false) => Side::Above,
    }
}

/// `new` against `to`, on the side where it stands here, moved on over whatever is there already.
fn beside(new: &Local, to: &Local, at: &Monitor, placed: &[Option<Monitor>]) -> Monitor {
    let (w, h) = new.pixels;
    let side = side(&new.screen, &to.screen);
    // How far along the edge, in the neighbour's pixels, still touching it.
    let along = |mine: f32, its: f32, its_len: f32, px: u16, own: u16| {
        let off = if its_len > 0.0 {
            (mine - its) / its_len * f32::from(px)
        } else {
            0.0
        };
        (off.round() as i32).clamp(-i32::from(own), i32::from(px))
    };
    let (s, t) = (&new.screen, &to.screen);
    let (x, y) = match side {
        Side::Right => (at.right(), at.y + along(s.y, t.y, t.h, at.h, h)),
        Side::Left => (at.x - i32::from(w), at.y + along(s.y, t.y, t.h, at.h, h)),
        Side::Below => (at.x + along(s.x, t.x, t.w, at.w, w), at.bottom()),
        Side::Above => (at.x + along(s.x, t.x, t.w, at.w, w), at.y - i32::from(h)),
    };
    let scale = new.scale;
    let mut m = Monitor { x, y, w, h, scale };
    // Always further in one direction, past one monitor each time: it ends, and touches the last one passed.
    while let Some(q) = placed.iter().flatten().find(|q| q.overlaps(&m)) {
        match side {
            Side::Right => m.x = q.right(),
            Side::Left => m.x = q.x - i32::from(w),
            Side::Below => m.y = q.bottom(),
            Side::Above => m.y = q.y - i32::from(h),
        }
    }
    m
}

impl Layout {
    /// The remote monitors for `locals`, in the same order.
    pub fn of(locals: &[Local]) -> Result<Layout, Refused> {
        if locals.is_empty() || locals.len() > MAX_MONITORS {
            return Err(Refused::Count);
        }
        let main = locals.iter().position(|l| l.primary).unwrap_or(0);
        let mut placed: Vec<Option<Monitor>> = vec![None; locals.len()];
        placed[main] = Some(Monitor {
            x: 0,
            y: 0,
            w: locals[main].pixels.0,
            h: locals[main].pixels.1,
            scale: locals[main].scale,
        });
        // The nearest pair first; of equally near ones the pair with the longest common edge.
        let near = |i: usize, j: usize| {
            let (a, b) = (&locals[i].screen, &locals[j].screen);
            let (dx, dy) = a.gaps(b);
            (dx.hypot(dy), -a.shared(b))
        };
        loop {
            let next = (0..locals.len())
                .filter(|&i| placed[i].is_none())
                .flat_map(|i| (0..locals.len()).map(move |j| (i, j)))
                .filter(|&(_, j)| placed[j].is_some())
                .min_by(|a, b| {
                    let (a, b) = (near(a.0, a.1), near(b.0, b.1));
                    a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
                });
            let Some((i, j)) = next else { break };
            let Some(at) = placed[j] else { break };
            placed[i] = Some(beside(&locals[i], &locals[j], &at, &placed));
        }
        Layout::new(placed.into_iter().flatten().collect())
    }

    /// Checks monitors that came over the pipe, or from [`Self::of`].
    pub fn new(monitors: Vec<Monitor>) -> Result<Layout, Refused> {
        if monitors.is_empty() || monitors.len() > MAX_MONITORS {
            return Err(Refused::Count);
        }
        let far = i32::from(MAX_WIDTH.max(MAX_HEIGHT)) * 2;
        let fine = |m: &Monitor| {
            valid_size(m.w, m.h) == (m.w, m.h)
                && (100..=500).contains(&m.scale)
                && m.x.unsigned_abs() <= far.unsigned_abs()
                && m.y.unsigned_abs() <= far.unsigned_abs()
        };
        if !monitors.iter().all(fine) || monitors.iter().filter(|m| m.is_primary()).count() != 1 {
            return Err(Refused::Rules);
        }
        for (i, m) in monitors.iter().enumerate() {
            let mut others = (monitors.iter().enumerate()).filter(|(j, _)| *j != i);
            if others.clone().any(|(_, o)| m.overlaps(o))
                || (monitors.len() > 1 && !others.any(|(_, o)| m.touches(o)))
            {
                return Err(Refused::Rules);
            }
        }
        let left = monitors.iter().map(|m| m.x).min().unwrap_or(0);
        let top = monitors.iter().map(|m| m.y).min().unwrap_or(0);
        let w = monitors.iter().map(Monitor::right).max().unwrap_or(0) - left;
        let h = monitors.iter().map(Monitor::bottom).max().unwrap_or(0) - top;
        if w > i32::from(MAX_WIDTH)
            || h > i32::from(MAX_HEIGHT)
            || w as usize * h as usize > MAX_PIXELS
        {
            return Err(Refused::TooLarge);
        }
        Ok(Layout {
            monitors,
            left,
            top,
            size: (w as u16, h as u16),
        })
    }

    pub fn monitors(&self) -> &[Monitor] {
        &self.monitors
    }

    /// The desktop all monitors span.
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Monitor `i`'s part of the desktop's picture.
    pub fn part(&self, i: usize) -> Rect {
        self.monitors.get(i).map_or(Rect::default(), |m| Rect {
            x: (m.x - self.left) as u16,
            y: (m.y - self.top) as u16,
            w: m.w,
            h: m.h,
        })
    }

    /// The remote pixel at `x`, `y` of this computer's desktop, where monitor `i`'s picture covers `pictures[i]`. The
    /// system keeps sending a drag to the window it began in, so the point may be on another monitor; between or beside
    /// them the nearest one counts.
    pub fn remote_point(&self, pictures: &[Area], x: f32, y: f32) -> Option<(u16, u16)> {
        let (i, a) = pictures
            .iter()
            .enumerate()
            .take(self.monitors.len())
            .filter(|(_, a)| a.w > 0.0 && a.h > 0.0)
            .min_by(|a, b| a.1.distance(x, y).total_cmp(&b.1.distance(x, y)))?;
        let part = self.part(i);
        let map = |v: f32, from: f32, len: f32, px: u16| {
            let at = ((v - from) / len * f32::from(px) + 0.001).floor();
            at.clamp(0.0, f32::from(px.saturating_sub(1))) as u16
        };
        Some((
            part.x + map(x, a.x, a.w, part.w),
            part.y + map(y, a.y, a.h, part.h),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: f32, y: f32, w: f32, h: f32) -> Area {
        Area { x, y, w, h }
    }

    fn local(screen: Area, pixels: (u16, u16), scale: u16, primary: bool) -> Local {
        Local {
            screen,
            pixels,
            scale,
            primary,
        }
    }

    /// A monitor at 100 % whose picture is all of it.
    fn plain(x: f32, y: f32, w: u16, h: u16, primary: bool) -> Local {
        let screen = area(x, y, f32::from(w), f32::from(h));
        local(screen, (w, h), 100, primary)
    }

    fn at(l: &[Local]) -> Vec<(i32, i32)> {
        let layout = Layout::of(l).expect("layout");
        layout.monitors().iter().map(|m| (m.x, m.y)).collect()
    }

    #[test]
    fn plain_arrangements_stay_as_they_are() {
        // Right, left and above the main one, with an offset.
        let l = [
            plain(0.0, 0.0, 1920, 1080, true),
            plain(1920.0, 200.0, 1280, 1024, false),
            plain(-2560.0, -100.0, 2560, 1440, false),
            plain(300.0, -1080.0, 1920, 1080, false),
        ];
        assert_eq!(at(&l), [(0, 0), (1920, 200), (-2560, -100), (300, -1080)]);
        let layout = Layout::of(&l).expect("layout");
        assert_eq!(layout.size(), (5760, 2420));
        let main = layout.part(0);
        assert_eq!((main.x, main.y, main.w, main.h), (2560, 1080, 1920, 1080));
        assert_eq!((layout.part(2).x, layout.part(3).y), (0, 0));
        // The main one needn't be the first.
        let l = [
            plain(-1920.0, 0.0, 1920, 1080, false),
            plain(0.0, 0.0, 1920, 1080, true),
        ];
        assert_eq!(at(&l), [(-1920, 0), (0, 0)]);
        assert_eq!(Layout::of(&l).expect("layout").part(1).x, 1920);
    }

    /// A Retina display is twice as large in pixels as on the desk: its neighbours move with its edges.
    #[test]
    fn monitors_of_other_scales_touch_without_overlapping() {
        let retina = local(area(0.0, 0.0, 1512.0, 982.0), (3024, 1964), 200, true);
        let right = plain(1512.0, 491.0, 1920, 1080, false);
        let above = plain(0.0, -1080.0, 1920, 1080, false);
        assert_eq!(
            at(&[retina, right, above]),
            [(0, 0), (3024, 982), (0, -1080)]
        );
        // Strips and menu bars make the picture smaller than its monitor.
        let small = local(area(1512.0, 0.0, 1920.0, 1080.0), (1920, 1050), 100, false);
        assert_eq!(at(&[retina, small]), [(0, 0), (3024, 0)]);
    }

    #[test]
    fn a_monitor_left_out_leaves_no_gap() {
        let l = [
            plain(0.0, 0.0, 1920, 1080, true),
            plain(3840.0, 0.0, 1920, 1080, false),
        ];
        assert_eq!(at(&l), [(0, 0), (1920, 0)]);
        // Only a corner in common, or not even that.
        let l = [
            plain(0.0, 0.0, 1000, 800, true),
            plain(1200.0, 900.0, 1000, 800, false),
        ];
        assert_eq!(at(&l), [(0, 0), (1000, 800)]);
    }

    #[test]
    fn what_no_server_takes_is_refused() {
        assert_eq!(Layout::of(&[]), Err(Refused::Count));
        let many: Vec<Local> = (0..17)
            .map(|i| plain(i as f32 * 200.0, 0.0, 200, 200, i == 0))
            .collect();
        assert_eq!(Layout::of(&many), Err(Refused::Count));
        assert!(Layout::of(&many[..16]).is_ok());
        let wide = [
            plain(0.0, 0.0, 5120, 2880, true),
            plain(5120.0, 0.0, 3840, 2160, false),
        ];
        assert_eq!(Layout::of(&wide), Err(Refused::TooLarge));
        let m = |x, y, w| Monitor {
            x,
            y,
            w,
            h: 600,
            scale: 100,
        };
        for bad in [
            vec![m(0, 0, 800), m(700, 0, 800)],
            vec![m(0, 0, 800), m(801, 0, 800)],
            vec![m(10, 0, 800)],
            vec![m(0, 0, 801)],
            vec![m(0, 0, 100)],
            vec![m(0, 0, 800), m(i32::MAX, 0, 800)],
            vec![m(0, 0, 800), m(i32::MIN, i32::MIN, 800)],
            vec![Monitor {
                scale: 99,
                ..m(0, 0, 800)
            }],
        ] {
            assert_eq!(Layout::new(bad.clone()), Err(Refused::Rules), "{bad:?}");
        }
        assert!(Layout::new(vec![m(0, 0, 800), m(800, 600, 800)]).is_ok());
    }

    /// Whatever stands on the desk, also things no desk has: the rules hold and every size is kept.
    #[test]
    fn any_arrangement_becomes_a_valid_layout() {
        let mut seed = 0x2545_F491u32;
        let mut next = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        let mut large = 0;
        for _ in 0..20_000 {
            let n = 1 + next(6) as usize;
            let locals: Vec<Local> = (0..n)
                .map(|i| {
                    let scale = [100, 125, 150, 200][next(4) as usize];
                    let (w, h) = (200 + next(900) as u16 * 2, 200 + next(1200) as u16);
                    let one = f32::from(scale) / 100.0;
                    let screen = area(
                        next(6000) as f32 - 3000.0,
                        next(4000) as f32 - 2000.0,
                        f32::from(w) / one,
                        f32::from(h) / one,
                    );
                    local(screen, (w, h), scale, i == 0)
                })
                .collect();
            match Layout::of(&locals) {
                Ok(l) => {
                    for (m, s) in l.monitors().iter().zip(&locals) {
                        assert_eq!(((m.w, m.h), m.scale), (s.pixels, s.scale));
                    }
                }
                Err(Refused::TooLarge) => large += 1,
                Err(e) => panic!("{e:?} {locals:?}"),
            }
        }
        assert!(large < 10_000, "{large}");
    }

    #[test]
    fn a_drag_goes_on_over_the_next_monitor() {
        // Main 1512x982 points at 200 %, with a 26 point strip; a plain monitor on its right.
        let locals = [
            local(area(0.0, 0.0, 1512.0, 982.0), (3024, 1912), 200, true),
            local(area(1512.0, 0.0, 1920.0, 1080.0), (1920, 1054), 100, false),
        ];
        let layout = Layout::of(&locals).expect("layout");
        let pictures = [
            area(0.0, 26.0, 1512.0, 956.0),
            area(1512.0, 26.0, 1920.0, 1054.0),
        ];
        let to = |x, y| layout.remote_point(&pictures, x, y).expect("point");
        assert_eq!(to(0.0, 26.0), (0, 0));
        assert_eq!(to(1511.5, 981.5), (3023, 1911));
        assert_eq!(
            to(1512.0, 26.0),
            (3024, 0),
            "the next monitor's first pixel"
        );
        assert_eq!(to(1700.0, 126.0), (3024 + 188, 100));
        assert_eq!(
            to(100.0, 3.0),
            (200, 0),
            "over the strip: the edge below it"
        );
        assert_eq!(to(-50.0, 5000.0), (0, 1911));
        assert_eq!(to(9000.0, 9000.0), (4943, 1053));
        // Every pixel of a picture is hit in its middle.
        for x in 0..1920u16 {
            assert_eq!(to(1512.5 + f32::from(x), 26.5), (3024 + x, 0));
        }
        assert_eq!(layout.remote_point(&[], 1.0, 1.0), None);
        assert_eq!(layout.remote_point(&[Area::default(); 2], 1.0, 1.0), None);
    }
}
