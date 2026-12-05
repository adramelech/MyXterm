//! Split sizes of a terminal tab (APP_REVIEW_R1 #4): how much of the tab each pane gets.
//!
//! A tab's panes sit in rows of `cols` panes (`cols = n` side by side, `cols = 1` stacked, a near-square grid in
//! between). Every row has a height share and every pane a width share inside its row; shares are fractions that sum
//! to 1. A divider moves only the two panes beside it, and never makes either smaller than the minimum pane size.
//! Pure arithmetic: no GPUI, no allocation except when the arrangement itself changes.

/// One keyboard resize step: 5 % of the row or column.
pub const STEP: f32 = 0.05;
/// The smallest pane, in logical px: about 20 columns of the default 13 px font plus padding.
pub const MIN_W: f32 = 160.0;
/// The smallest pane height: the 24 px identity strip, its band and about five rows.
pub const MIN_H: f32 = 112.0;
/// The visible divider between panes, in logical px.
pub const GAP: f32 = 1.0;
/// UI_SPEC §1: warn once when a pane would drop below 80 columns.
pub const WARN_COLS: u16 = 80;

/// Which way a divider moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// A vertical divider between two panes of one row (moves left and right).
    Cols,
    /// A horizontal divider between two rows (moves up and down).
    Rows,
}

/// A keyboard resize: moves the focused pane's divider this way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Number of rows for `n` panes in rows of `cols`.
pub fn row_count(cols: usize, n: usize) -> usize {
    n.div_ceil(cols.max(1))
}

/// Panes in row `r` (the last row of a grid may be short).
pub fn row_len(cols: usize, n: usize, r: usize) -> usize {
    let cols = cols.max(1);
    n.saturating_sub(r * cols).min(cols)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Splits {
    /// The arrangement these shares belong to: `(cols, n)`.
    key: (usize, usize),
    rows: Vec<f32>,
    widths: Vec<Vec<f32>>,
}

impl Default for Splits {
    fn default() -> Self {
        Self::new(1, 1)
    }
}

impl Splits {
    /// Equal shares for `n` panes in rows of `cols`.
    pub fn new(cols: usize, n: usize) -> Self {
        let cols = cols.max(1);
        let n = n.max(1);
        let rc = row_count(cols, n);
        Self {
            key: (cols, n),
            rows: vec![1.0 / rc as f32; rc],
            widths: (0..rc)
                .map(|r| {
                    let len = row_len(cols, n, r);
                    vec![1.0 / len as f32; len]
                })
                .collect(),
        }
    }

    pub fn matches(&self, cols: usize, n: usize) -> bool {
        self.key == (cols.max(1), n.max(1))
    }

    /// Back to equal shares when the arrangement changed some other way (layout switch).
    pub fn fit(&mut self, cols: usize, n: usize) {
        if !self.matches(cols, n) {
            *self = Self::new(cols, n);
        }
    }

    /// Equal shares again (double-click on a divider, "Equal pane sizes").
    pub fn reset(&mut self) {
        *self = Self::new(self.key.0, self.key.1);
    }

    /// Whether every share is equal (nothing to reset).
    pub fn is_equal(&self) -> bool {
        *self == Self::new(self.key.0, self.key.1)
    }

    /// Height share of row `r` (equal shares if these splits are for another arrangement).
    pub fn row(&self, cols: usize, n: usize, r: usize) -> f32 {
        if self.matches(cols, n) {
            self.rows.get(r).copied().unwrap_or(0.0)
        } else {
            1.0 / row_count(cols, n).max(1) as f32
        }
    }

    /// Width share of pane `k` in row `r`.
    pub fn width(&self, cols: usize, n: usize, r: usize, k: usize) -> f32 {
        if self.matches(cols, n) {
            self.widths
                .get(r)
                .and_then(|w| w.get(k))
                .copied()
                .unwrap_or(0.0)
        } else {
            1.0 / row_len(cols, n, r).max(1) as f32
        }
    }

    /// Pane `at` was split; the new pane is `at + 1` and the arrangement is now `(cols, n)`. Side by side (or
    /// stacked) both before and after, the two halves share the old pane's space and every other pane keeps its
    /// size; any other change (a grid reflows) starts from equal shares.
    pub fn split(&mut self, at: usize, cols: usize, n: usize) {
        let (old_cols, old_n) = self.key;
        let one_row = |c: usize, m: usize| c >= m;
        if n == old_n + 1 && at < old_n {
            if one_row(old_cols, old_n) && one_row(cols, n) {
                let w = &mut self.widths[0];
                let half = w[at] / 2.0;
                w[at] = half;
                w.insert(at + 1, half);
                self.key = (cols, n);
                return;
            }
            if old_cols == 1 && cols == 1 {
                let half = self.rows[at] / 2.0;
                self.rows[at] = half;
                self.rows.insert(at + 1, half);
                self.widths.insert(at + 1, vec![1.0]);
                self.key = (cols, n);
                return;
            }
        }
        *self = Self::new(cols, n);
    }

    /// Pane `i` was closed and the arrangement is now `(cols, n)`. Side by side (or stacked) its space goes to its
    /// neighbour (the one before it, or after it when it was first), so no other pane changes; otherwise equal.
    pub fn remove(&mut self, i: usize, cols: usize, n: usize) {
        let (old_cols, old_n) = self.key;
        if n + 1 == old_n && i < old_n && n > 0 {
            if old_cols >= old_n && cols >= n {
                let w = &mut self.widths[0];
                let freed = w.remove(i);
                let j = i.saturating_sub(1).min(w.len() - 1);
                w[j] += freed;
                self.key = (cols, n);
                return;
            }
            if old_cols == 1 && cols == 1 {
                let freed = self.rows.remove(i);
                self.widths.remove(i);
                let j = i.saturating_sub(1).min(self.rows.len() - 1);
                self.rows[j] += freed;
                self.key = (cols, n);
                return;
            }
        }
        *self = Self::new(cols, n);
    }

    /// The shares a divider sits between: row heights, or the widths of row `r`.
    fn line_mut(&mut self, axis: Axis, r: usize) -> Option<&mut Vec<f32>> {
        match axis {
            Axis::Rows => Some(&mut self.rows),
            Axis::Cols => self.widths.get_mut(r),
        }
    }

    /// Drags divider `d` (between items `d` and `d + 1`) of `axis` (in row `r` for columns) to `pos` px from the
    /// start of a line `extent` px long. Returns whether anything moved.
    pub fn drag_to(&mut self, axis: Axis, r: usize, d: usize, pos: f32, extent: f32) -> bool {
        let min_px = match axis {
            Axis::Cols => MIN_W,
            Axis::Rows => MIN_H,
        };
        let Some(line) = self.line_mut(axis, r) else {
            return false;
        };
        if d + 1 >= line.len() || !extent.is_finite() || !pos.is_finite() {
            return false;
        }
        let avail = (extent - GAP * (line.len() - 1) as f32).max(1.0);
        let before: f32 = line[..d].iter().sum();
        // The pointer sits on the divider, which starts after `d` gaps and pane `d`.
        let target = (pos - GAP * d as f32 - GAP / 2.0) / avail - before;
        let delta = target - line[d];
        move_pair(line, d, delta, min_px / avail)
    }

    /// Moves divider `d` by `delta` (a share of the line), clamped. `extent` is the line's length in px, if known.
    pub fn nudge_divider(
        &mut self,
        axis: Axis,
        r: usize,
        d: usize,
        delta: f32,
        extent: Option<f32>,
    ) -> bool {
        let min_px = match axis {
            Axis::Cols => MIN_W,
            Axis::Rows => MIN_H,
        };
        let Some(line) = self.line_mut(axis, r) else {
            return false;
        };
        if d + 1 >= line.len() {
            return false;
        }
        let min = match extent {
            Some(e) if e.is_finite() && e > 0.0 => {
                min_px / (e - GAP * (line.len() - 1) as f32).max(1.0)
            }
            // Size unknown (not drawn yet): keep a tenth of the line.
            _ => 0.1,
        };
        move_pair(line, d, delta, min)
    }

    /// Keyboard resize (one [`STEP`]): moves the focused pane's divider in `dir`: its right (bottom) edge when it
    /// has a neighbour there, else its left (top) edge. `size` is the tab's pane area in px, if known.
    pub fn nudge(&mut self, focused: usize, dir: Dir, size: Option<(f32, f32)>) -> bool {
        let (cols, n) = self.key;
        if focused >= n {
            return false;
        }
        let r = focused / cols;
        let (axis, len, at, extent) = match dir {
            Dir::Left | Dir::Right => (
                Axis::Cols,
                row_len(cols, n, r),
                focused % cols,
                size.map(|s| s.0),
            ),
            Dir::Up | Dir::Down => (Axis::Rows, row_count(cols, n), r, size.map(|s| s.1)),
        };
        if len < 2 {
            return false;
        }
        let d = if at + 1 < len { at } else { at - 1 };
        let delta = match dir {
            Dir::Left | Dir::Up => -STEP,
            Dir::Right | Dir::Down => STEP,
        };
        self.nudge_divider(axis, r, d, delta, extent)
    }

    /// Width in px of pane `i` when the pane area is `total` px wide.
    pub fn pane_width(&self, i: usize, total: f32) -> f32 {
        let (cols, n) = self.key;
        if i >= n {
            return 0.0;
        }
        let r = i / cols;
        let len = row_len(cols, n, r);
        (total - GAP * (len - 1) as f32).max(0.0) * self.width(cols, n, r, i % cols)
    }
}

/// Moves `delta` of share from item `d + 1` to item `d`, keeping both at least `min` (or half their sum when the
/// line is too small for two minimums). Returns whether the shares changed.
fn move_pair(line: &mut [f32], d: usize, delta: f32, min: f32) -> bool {
    let (a, b) = (line[d], line[d + 1]);
    let total = a + b;
    let min = min.clamp(0.0, total / 2.0);
    let na = (a + delta).clamp(min, total - min);
    if (na - a).abs() < 1e-6 {
        return false;
    }
    line[d] = na;
    line[d + 1] = total - na;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn sum(v: &[f32]) -> f32 {
        v.iter().sum()
    }

    #[test]
    fn shapes_are_rows_of_cols() {
        assert_eq!(row_count(3, 5), 2);
        assert_eq!(row_len(3, 5, 0), 3);
        assert_eq!(row_len(3, 5, 1), 2);
        assert_eq!(row_len(1, 4, 3), 1);
        assert_eq!(row_len(4, 4, 1), 0);
        let s = Splits::new(2, 3);
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.widths[1].len(), 1);
        assert!(s.is_equal());
    }

    #[test]
    fn splitting_side_by_side_halves_only_the_split_pane() {
        let mut s = Splits::new(2, 2);
        assert!(s.nudge_divider(Axis::Cols, 0, 0, 0.2, Some(1000.0)));
        assert!(close(s.widths[0][0], 0.7));
        // Columns layout of three panes (cols = n): pane 0 splits, pane 1 keeps its 30 %.
        s.split(0, 3, 3);
        assert!(s.matches(3, 3));
        assert!(close(s.widths[0][0], 0.35) && close(s.widths[0][1], 0.35));
        assert!(close(s.widths[0][2], 0.3));
        assert!(close(sum(&s.widths[0]), 1.0));
    }

    #[test]
    fn splitting_stacked_halves_the_row() {
        let mut s = Splits::new(1, 1);
        s.split(0, 1, 2);
        assert_eq!(s.rows, vec![0.5, 0.5]);
        s.split(1, 1, 3);
        assert_eq!(s.rows, vec![0.5, 0.25, 0.25]);
        assert_eq!(s.widths.len(), 3);
    }

    #[test]
    fn a_grid_reflow_starts_equal() {
        let mut s = Splits::new(2, 2);
        s.nudge_divider(Axis::Cols, 0, 0, 0.2, None);
        // Two side by side, a third makes a 2-column grid: equal shares.
        s.split(1, 2, 3);
        assert_eq!(s, Splits::new(2, 3));
    }

    #[test]
    fn closing_gives_the_space_to_the_neighbour() {
        let mut s = Splits::new(3, 3);
        s.widths[0] = vec![0.2, 0.3, 0.5];
        s.remove(1, 2, 2);
        assert!(close(s.widths[0][0], 0.5) && close(s.widths[0][1], 0.5));
        let mut s = Splits::new(3, 3);
        s.widths[0] = vec![0.2, 0.3, 0.5];
        // The first pane's space goes to the one after it.
        s.remove(0, 2, 2);
        assert!(close(s.widths[0][0], 0.5) && close(s.widths[0][1], 0.5));
        let mut s = Splits::new(1, 3);
        s.rows = vec![0.6, 0.2, 0.2];
        s.remove(2, 1, 2);
        assert!(close(s.rows[0], 0.6) && close(s.rows[1], 0.4));
        assert_eq!(s.widths.len(), 2);
        // Down to one pane.
        let mut s = Splits::new(2, 2);
        s.remove(1, 1, 1);
        assert_eq!(s, Splits::new(1, 1));
    }

    #[test]
    fn keyboard_steps_are_five_percent_and_move_the_focused_divider() {
        let mut s = Splits::new(2, 2);
        assert!(s.nudge(0, Dir::Right, Some((2000.0, 800.0))));
        assert!(close(s.widths[0][0], 0.55));
        // The right pane has no right neighbour: its left edge moves.
        assert!(s.nudge(1, Dir::Right, Some((2000.0, 800.0))));
        assert!(close(s.widths[0][0], 0.60));
        assert!(s.nudge(1, Dir::Left, Some((2000.0, 800.0))));
        assert!(close(s.widths[0][0], 0.55));
        // No rows to move in a side-by-side tab.
        assert!(!s.nudge(0, Dir::Down, Some((2000.0, 800.0))));
        let mut s = Splits::new(1, 2);
        assert!(s.nudge(1, Dir::Up, Some((800.0, 2000.0))));
        assert!(close(s.rows[0], 0.45));
        assert!(
            !s.nudge(0, Dir::Left, None),
            "stacked panes have no width split"
        );
        assert!(!Splits::new(1, 1).nudge(0, Dir::Right, None));
    }

    #[test]
    fn no_pane_goes_below_the_minimum() {
        // 800 px wide, two panes: the minimum share is 160 / 799.
        let mut s = Splits::new(2, 2);
        for _ in 0..40 {
            s.nudge(0, Dir::Left, Some((800.0, 600.0)));
        }
        let min = MIN_W / (800.0 - GAP);
        assert!(close(s.widths[0][0], min), "{}", s.widths[0][0]);
        assert!(!s.nudge(0, Dir::Left, Some((800.0, 600.0))), "at the limit");
        assert!(s.pane_width(0, 800.0) >= MIN_W - 0.01);
        // Dragging far past the edge clamps the same way.
        assert!(s.drag_to(Axis::Cols, 0, 0, 10_000.0, 800.0));
        assert!(close(s.widths[0][1], min));
        assert!(close(sum(&s.widths[0]), 1.0));
        // Too small for two minimums: the pair just stays equal.
        let mut s = Splits::new(2, 2);
        assert!(!s.drag_to(Axis::Cols, 0, 0, 10.0, 200.0));
        assert!(s.is_equal());
        // Rows use the height minimum.
        let mut s = Splits::new(1, 2);
        s.drag_to(Axis::Rows, 0, 0, 0.0, 601.0);
        assert!(close(s.rows[0], MIN_H / 600.0));
    }

    #[test]
    fn dragging_puts_the_divider_under_the_pointer() {
        let mut s = Splits::new(2, 2);
        assert!(s.drag_to(Axis::Cols, 0, 0, 300.5, 1001.0));
        assert!(
            close(s.pane_width(0, 1001.0), 300.0),
            "{}",
            s.pane_width(0, 1001.0)
        );
        // Second divider of three: the first pane is untouched.
        let mut s = Splits::new(3, 3);
        assert!(s.drag_to(Axis::Cols, 0, 1, 800.0, 1002.0));
        assert!(close(s.widths[0][0], 1.0 / 3.0));
        assert!(close(sum(&s.widths[0]), 1.0));
        // A grid row divider moves the row heights; each row's own widths move independently.
        let mut s = Splits::new(2, 4);
        assert!(s.drag_to(Axis::Cols, 1, 0, 700.0, 1001.0));
        assert!(close(s.widths[0][0], 0.5), "row 0 unchanged");
        assert!(!close(s.widths[1][0], 0.5));
        assert!(
            !s.drag_to(Axis::Cols, 0, 1, 500.0, 1000.0),
            "no such divider"
        );
        assert!(!s.drag_to(Axis::Cols, 0, 0, f32::NAN, 1000.0));
    }

    #[test]
    fn shares_for_another_arrangement_read_as_equal() {
        let mut s = Splits::new(2, 2);
        s.nudge_divider(Axis::Cols, 0, 0, 0.2, None);
        assert!(close(s.width(1, 2, 0, 0), 1.0));
        assert!(close(s.row(1, 2, 1), 0.5));
        s.fit(1, 2);
        assert!(s.is_equal());
        s.nudge_divider(Axis::Rows, 0, 0, 0.1, None);
        assert!(!s.is_equal());
        s.reset();
        assert!(s.is_equal());
    }

    #[test]
    fn eighty_columns_is_the_warning_line() {
        // At 7.8 px cells and 2 × 8 px padding, 80 columns need 640 px.
        let s = Splits::new(2, 2);
        let cols = |w: f32| ((w - 16.0) / 7.8 + 1e-3).floor() as u16;
        assert!(cols(s.pane_width(0, 1281.0)) >= WARN_COLS);
        assert!(cols(s.pane_width(0, 1200.0)) < WARN_COLS);
    }
}
