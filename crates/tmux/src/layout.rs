//! How a tmux window is divided into panes (TERM-113): tmux's layout text read into a tree, and that tree placed on
//! screen. tmux decides the sizes in cells; here every pane gets the room its cells and its own strip need.
//!
//! Pure arithmetic. The text comes from the host: depth, panes and sizes are bounded.

/// Most panes of one window that are shown.
pub const MAX_PANES: usize = 32;
const MAX_DEPTH: usize = 12;
/// The largest side of a window, in cells.
pub const MAX_CELLS: u16 = 1000;

/// A pane, or a group of them, `w` by `h` cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub w: u16,
    pub h: u16,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// tmux's number of the pane (`%5`).
    Pane(u32),
    /// Side by side.
    Cols(Vec<Node>),
    /// One above the other.
    Rows(Vec<Node>),
}

/// Which way a line between panes moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// An upright line: it moves left and right.
    Cols,
    /// A flat line: it moves up and down.
    Rows,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// What the screen adds to cells: the size of one, and the width of the line between two panes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub cell_w: f32,
    pub cell_h: f32,
    pub gap: f32,
}

/// A line between two panes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub rect: Rect,
    pub axis: Axis,
    /// The pane to resize when the line is moved, and the cells it has along `axis` now; `None`: tmux has no command
    /// that moves this one.
    pub pane: Option<u32>,
    pub cells: u16,
    /// The most it can have.
    pub most: u16,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Placed {
    pub panes: Vec<(u32, Rect)>,
    pub lines: Vec<Line>,
}

/// Reads a layout: `b25d,80x24,0,0[80x12,0,0,1,80x11,0,13{40x11,0,13,2,39x11,41,13,3}]`. `None` for anything else,
/// a pane that is there twice, or more than is shown.
pub fn parse(text: &str) -> Option<Node> {
    let (sum, rest) = text.trim_end().split_once(',')?;
    if sum.len() != 4 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut r = Reader {
        b: rest.as_bytes(),
        at: 0,
        panes: Vec::new(),
    };
    let node = r.node(0)?;
    (r.at == r.b.len()).then_some(node)
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
    panes: Vec<u32>,
}

impl Reader<'_> {
    fn number(&mut self) -> Option<u32> {
        let from = self.at;
        let mut n = 0u32;
        while let Some(d) = self.b.get(self.at).filter(|b| b.is_ascii_digit()) {
            n = n.checked_mul(10)?.checked_add(u32::from(d - b'0'))?;
            self.at += 1;
        }
        (self.at > from).then_some(n)
    }

    fn side(&mut self) -> Option<u16> {
        // tmux allows up to 10,000: what is beyond the largest pane here isn't shown.
        let n = u16::try_from(self.number()?).ok()?;
        (1..=10_000).contains(&n).then_some(n.min(MAX_CELLS))
    }

    fn take(&mut self, b: u8) -> Option<()> {
        (self.b.get(self.at) == Some(&b)).then(|| self.at += 1)
    }

    fn node(&mut self, depth: usize) -> Option<Node> {
        if depth > MAX_DEPTH {
            return None;
        }
        let w = self.side()?;
        self.take(b'x')?;
        let h = self.side()?;
        self.take(b',')?;
        self.number()?;
        self.take(b',')?;
        self.number()?;
        let kind = match self.b.get(self.at)? {
            b',' => {
                self.at += 1;
                let id = self.number()?;
                if self.panes.len() == MAX_PANES || self.panes.contains(&id) {
                    return None;
                }
                self.panes.push(id);
                Kind::Pane(id)
            }
            b'{' => Kind::Cols(self.group(b'}', depth)?),
            b'[' => Kind::Rows(self.group(b']', depth)?),
            _ => return None,
        };
        Some(Node { w, h, kind })
    }

    fn group(&mut self, end: u8, depth: usize) -> Option<Vec<Node>> {
        self.at += 1;
        let mut v = vec![self.node(depth + 1)?];
        while self.take(end).is_none() {
            self.take(b',')?;
            v.push(self.node(depth + 1)?);
        }
        Some(v)
    }
}

impl Node {
    /// Its panes with their cells, from the top left.
    pub fn panes(&self) -> Vec<(u32, u16, u16)> {
        let mut v = Vec::new();
        self.each(&mut |id, w, h| v.push((id, w, h)));
        v
    }

    fn each(&self, f: &mut impl FnMut(u32, u16, u16)) {
        match &self.kind {
            Kind::Pane(id) => f(*id, self.w, self.h),
            Kind::Cols(v) | Kind::Rows(v) => v.iter().for_each(|n| n.each(f)),
        }
    }

    pub fn has(&self, id: u32) -> bool {
        self.panes().iter().any(|p| p.0 == id)
    }

    /// What this part needs on screen beyond its cells. `chrome`: what a pane needs (its strip, the space around its
    /// text).
    fn extra(&self, m: &Metrics, chrome: &impl Fn(u32) -> (f32, f32)) -> (f32, f32) {
        let fold = |v: &[Node], along: fn((f32, f32)) -> (f32, f32), line: f32| {
            let (mut sum, mut most) = (0.0f32, 0.0f32);
            for n in v {
                let (a, b) = along(n.extra(m, chrome));
                sum += a;
                most = most.max(b);
            }
            (sum + line * (v.len() - 1) as f32, most)
        };
        match &self.kind {
            Kind::Pane(id) => chrome(*id),
            // tmux keeps one cell for the line between two panes; here it is `gap` wide.
            Kind::Cols(v) => fold(v, |e| e, m.gap - m.cell_w),
            Kind::Rows(v) => {
                let (h, w) = fold(v, |(w, h)| (h, w), m.gap - m.cell_h);
                (w, h)
            }
        }
    }

    /// The largest window, in cells, whose panes all fit into `area` when it is divided like this one.
    pub fn fit(
        &self,
        area: (f32, f32),
        m: &Metrics,
        chrome: &impl Fn(u32) -> (f32, f32),
    ) -> (u16, u16) {
        let (ew, eh) = self.extra(m, chrome);
        let cells = |space: f32, cell: f32, least: f32| {
            ((space / cell.max(1.0)) + 1e-3)
                .floor()
                .clamp(least, f32::from(MAX_CELLS)) as u16
        };
        (
            cells(area.0 - ew, m.cell_w, 10.0),
            cells(area.1 - eh, m.cell_h, 3.0),
        )
    }

    /// Where everything goes in `area`. Room that is left over goes to the last pane of a group; if there is too
    /// little (another terminal keeps the window larger), every pane gives in proportion.
    pub fn place(
        &self,
        area: (f32, f32),
        m: &Metrics,
        chrome: &impl Fn(u32) -> (f32, f32),
    ) -> Placed {
        let mut out = Placed::default();
        let all = Rect {
            x: 0.0,
            y: 0.0,
            w: area.0.max(0.0),
            h: area.1.max(0.0),
        };
        self.put(all, m, chrome, &mut out);
        out
    }

    fn put(&self, r: Rect, m: &Metrics, chrome: &impl Fn(u32) -> (f32, f32), out: &mut Placed) {
        let (v, axis) = match &self.kind {
            Kind::Pane(id) => return out.panes.push((*id, r)),
            Kind::Cols(v) => (v, Axis::Cols),
            Kind::Rows(v) => (v, Axis::Rows),
        };
        let cols = axis == Axis::Cols;
        let want: Vec<f32> = (v.iter())
            .map(|n| {
                let e = n.extra(m, chrome);
                if cols {
                    f32::from(n.w) * m.cell_w + e.0
                } else {
                    f32::from(n.h) * m.cell_h + e.1
                }
                .max(1.0)
            })
            .collect();
        let whole = if cols { r.w } else { r.h };
        let room = (whole - m.gap * (v.len() - 1) as f32).max(0.0);
        let scale = (room / want.iter().sum::<f32>()).min(1.0);
        let mut at = 0.0;
        for (i, n) in v.iter().enumerate() {
            let last = i + 1 == v.len();
            let len = if last {
                (whole - at).max(0.0)
            } else {
                want[i] * scale
            };
            let part = |at: f32, len: f32| {
                if cols {
                    Rect {
                        x: r.x + at,
                        w: len,
                        ..r
                    }
                } else {
                    Rect {
                        y: r.y + at,
                        h: len,
                        ..r
                    }
                }
            };
            n.put(part(at, len), m, chrome, out);
            at += len;
            if !last {
                let next = &v[i + 1];
                let along = |n: &Node| if cols { n.w } else { n.h };
                let both = along(n).saturating_add(along(next));
                // tmux moves the line after a pane, except for the last one of a group: there the line before it.
                let (pane, cells) = match n.leaf_across(axis) {
                    Some(p) => (Some(p), along(n)),
                    None => (None, along(n)),
                };
                out.lines.push(Line {
                    rect: part(at, m.gap),
                    axis,
                    pane,
                    cells,
                    most: both.saturating_sub(1).max(1),
                });
                at += m.gap;
            }
        }
    }

    /// A pane whose size along `axis` is this whole part's: resizing it resizes the part.
    fn leaf_across(&self, axis: Axis) -> Option<u32> {
        match (&self.kind, axis) {
            (Kind::Pane(id), _) => Some(*id),
            (Kind::Rows(v), Axis::Cols) | (Kind::Cols(v), Axis::Rows) => {
                v.iter().find_map(|n| match n.kind {
                    Kind::Pane(id) => Some(id),
                    _ => None,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREE: &str = "b25d,80x24,0,0[80x12,0,0,1,80x11,0,13{40x11,0,13,2,39x11,41,13,3}]";
    const M: Metrics = Metrics {
        cell_w: 8.0,
        cell_h: 16.0,
        gap: 1.0,
    };

    fn chrome(_: u32) -> (f32, f32) {
        (12.0, 30.0)
    }

    #[test]
    fn a_layout_is_read_and_nothing_else() {
        let n = parse(THREE).unwrap();
        assert_eq!(n.panes(), [(1, 80, 12), (2, 40, 11), (3, 39, 11)]);
        assert_eq!(
            parse("b69d,90x25,0,0,0").unwrap().kind,
            Kind::Pane(0),
            "one pane"
        );
        for bad in [
            "",
            "b69d",
            "b69d,",
            "b69d,90x25,0,0",
            "b69d,90x25,0,0,0x",
            "b69d,0x25,0,0,0",
            "b69d,90x25,0,0{}",
            "b69d,90x25,0,0{45x25,0,0,0",
            "b69d,90x25,0,0{45x25,0,0,0,44x25,46,0,0}",
            "zzzz,90x25,0,0,0",
            "b69d,99999999999x25,0,0,0",
            "b69d,90x25,0,0<45x25,0,0,0>",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        // As large as tmux allows, and larger.
        let huge = parse("0000,10000x10000,0,0,0").unwrap();
        assert_eq!(huge.panes(), [(0, MAX_CELLS, MAX_CELLS)]);
        assert_eq!(parse("0000,10001x10,0,0,0"), None);
        let deep = format!(
            "b69d,{}1x1,0,0,1{}",
            "1x1,0,0{".repeat(5000),
            "}".repeat(5000)
        );
        assert_eq!(parse(&deep), None);
        let many: Vec<String> = (0..100).map(|i| format!("1x1,0,0,{i}")).collect();
        assert_eq!(
            parse(&format!("b69d,199x1,0,0{{{}}}", many.join(","))),
            None
        );
    }

    /// Whatever tmux makes of the size we ask for, every pane has room for all its cells.
    #[test]
    fn the_size_asked_for_leaves_room_for_every_cell() {
        for area in [(700.0, 500.0), (1311.0, 803.0), (1920.0, 1000.0)] {
            let n = parse(THREE).unwrap();
            let (w, h) = n.fit(area, &M, &chrome);
            // As tmux divides it: the parts of a group and the lines between them fill it.
            let real = format!(
                "b25d,{w}x{h},0,0[{w}x{a},0,0,1,{w}x{b},0,0{{{c}x{b},0,0,2,{d}x{b},0,0,3}}]",
                a = h / 2,
                b = h - h / 2 - 1,
                c = w / 2,
                d = w - w / 2 - 1,
            );
            let real = parse(&real).unwrap();
            let p = real.place(area, &M, &chrome);
            for ((id, r), (id2, cw, ch)) in p.panes.iter().zip(real.panes()) {
                assert_eq!(*id, id2);
                assert!(r.w + 0.01 >= f32::from(cw) * 8.0 + 12.0, "{id}: {r:?} {cw}");
                assert!(
                    r.h + 0.01 >= f32::from(ch) * 16.0 + 30.0,
                    "{id}: {r:?} {ch}"
                );
                assert!(r.x + r.w <= area.0 + 0.01 && r.y + r.h <= area.1 + 0.01);
            }
            // And no more than a cell and a line is left unused.
            assert!(area.0 - (f32::from(w) * 8.0 + 24.0) < 16.0 + 1.0);
        }
        assert_eq!(
            parse(THREE).unwrap().fit((0.0, f32::NAN), &M, &chrome).0,
            10,
            "never drawn"
        );
    }

    #[test]
    fn a_window_larger_than_the_tab_still_shows_every_pane() {
        let n = parse("b25d,300x24,0,0{150x24,0,0,1,149x24,151,0,2}").unwrap();
        let p = n.place((800.0, 300.0), &M, &chrome);
        assert!(p.panes.iter().all(|(_, r)| r.w > 350.0 && r.h == 300.0));
        let end = p.panes[1].1;
        assert!((end.x + end.w - 800.0).abs() < 0.01);
    }

    #[test]
    fn a_line_names_the_pane_that_moves_it() {
        let n = parse(THREE).unwrap();
        let p = n.place((700.0, 500.0), &M, &chrome);
        let flat = p.lines.iter().find(|l| l.axis == Axis::Rows).unwrap();
        assert_eq!((flat.pane, flat.cells, flat.most), (Some(1), 12, 22));
        let upright = p.lines.iter().find(|l| l.axis == Axis::Cols).unwrap();
        assert_eq!(
            (upright.pane, upright.cells, upright.most),
            (Some(2), 40, 78)
        );
        // The left part is itself two side by side inside a stack: no single pane has its width.
        let n = parse(
            "b25d,81x24,0,0{40x24,0,0[40x12,0,0{20x12,0,0,1,19x12,0,0,2},40x11,0,0{20x11,0,0,3,19x11,0,0,4}],40x24,0,0,5}",
        )
        .unwrap();
        let p = n.place((900.0, 600.0), &M, &chrome);
        assert!(p.lines.iter().any(|l| l.pane.is_none()));
    }
}
