//! What a press does, and where the window goes.

/// The drop-down window, as the app knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    /// Never opened, or its last tab was closed.
    None,
    Hidden,
    /// On the screen. `front`: it has the keyboard, or stays above every other program's window.
    Shown {
        front: bool,
    },
}

/// What a press of the key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Opens the window with a shell in it.
    Open,
    Show,
    Hide,
    /// Brings the window forward: it is open, but may be behind others (only where it can't stay above them).
    Raise,
}

pub fn press(w: Window) -> Step {
    match w {
        Window::None => Step::Open,
        Window::Hidden => Step::Show,
        Window::Shown { front: true } => Step::Hide,
        Window::Shown { front: false } => Step::Raise,
    }
}

/// A rectangle in the system's units; `y` grows downwards.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn holds(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// How far (squared) the point is from it; 0 inside.
    fn distance(&self, x: f64, y: f64) -> f64 {
        let dx = (self.x - x).max(x - (self.x + self.w)).max(0.0);
        let dy = (self.y - y).max(y - (self.y + self.h)).max(0.0);
        dx * dx + dy * dy
    }

    /// The part both cover, `None` if there is none.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn common(&self, o: &Rect) -> Option<Rect> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let w = (self.x + self.w).min(o.x + o.w) - x;
        let h = (self.y + self.h).min(o.y + o.h) - y;
        (w > 0.0 && h > 0.0).then_some(Rect { x, y, w, h })
    }
}

/// The screen with the pointer: the one that holds it, else the nearest (a pointer exactly on the last edge belongs to
/// no screen's half-open rectangle). `None` without screens.
pub fn screen_at(x: f64, y: f64, screens: &[Rect]) -> Option<usize> {
    if let Some(i) = screens.iter().position(|s| s.holds(x, y)) {
        return Some(i);
    }
    let near = |i: &usize| screens[*i].distance(x, y);
    (0..screens.len()).min_by(|a, b| near(a).total_cmp(&near(b)))
}

/// The shares of the screen the settings offer, in percent.
pub const WIDTHS: [u8; 4] = [100, 80, 65, 50];
pub const HEIGHTS: [u8; 4] = [30, 45, 60, 100];

/// A share from the settings file: the nearest one that is offered.
pub fn share_of(percent: u8, steps: &[u8]) -> u8 {
    let near = |s: &&u8| s.abs_diff(percent);
    steps.iter().min_by_key(near).copied().unwrap_or(100)
}

/// Where the window goes in a screen's free `area`: at its top, centred, `width` and `height` percent of it, at least
/// `min` (width, height) and never larger than the area.
pub fn drop_rect(area: Rect, width: u8, height: u8, min: (f64, f64)) -> Rect {
    let part = |whole: f64, percent: u8, min: f64| {
        (whole * f64::from(percent.min(100)) / 100.0)
            .max(min)
            .min(whole)
            .round()
    };
    let w = part(area.w, width, min.0);
    let h = part(area.h, height, min.1);
    Rect {
        x: area.x + ((area.w - w) / 2.0).round(),
        y: area.y,
        w,
        h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn the_same_key_shows_and_hides() {
        assert_eq!(press(Window::None), Step::Open);
        assert_eq!(press(Window::Hidden), Step::Show);
        assert_eq!(press(Window::Shown { front: true }), Step::Hide);
        // Behind another window (Linux): a press must not hide what the user can't see and wants.
        assert_eq!(press(Window::Shown { front: false }), Step::Raise);
    }

    #[test]
    fn the_window_opens_on_the_screen_with_the_pointer() {
        // A second screen left of and above the first.
        let s = [
            r(0.0, 0.0, 1512.0, 982.0),
            r(-1920.0, -200.0, 1920.0, 1080.0),
        ];
        assert_eq!(screen_at(700.0, 400.0, &s), Some(0));
        assert_eq!(screen_at(-5.0, 100.0, &s), Some(1));
        assert_eq!(screen_at(0.0, 0.0, &s), Some(0), "an edge is one screen's");
        // On the last edge, or in the dead corner beside a smaller screen: the nearest.
        assert_eq!(screen_at(1512.0, 500.0, &s), Some(0));
        assert_eq!(screen_at(-900.0, 950.0, &s), Some(1));
        assert_eq!(screen_at(1.0, 1.0, &[]), None);
    }

    #[test]
    fn it_is_at_the_top_centred_and_inside() {
        let area = r(-1920.0, 25.0, 1920.0, 1000.0);
        let min = (480.0, 320.0);
        assert_eq!(
            drop_rect(area, 100, 45, min),
            r(-1920.0, 25.0, 1920.0, 450.0)
        );
        assert_eq!(
            drop_rect(area, 50, 100, min),
            r(-1440.0, 25.0, 960.0, 1000.0)
        );
        // The least size wins over the share, the screen over the least size.
        assert_eq!(drop_rect(area, 100, 30, min).h, 320.0);
        let tiny = r(0.0, 0.0, 400.0, 250.0);
        assert_eq!(drop_rect(tiny, 50, 30, min), tiny);
        // A share above 100 from a broken file.
        assert_eq!(drop_rect(area, 255, 255, min), area);
        // Whole units: no blurred edge.
        let odd = drop_rect(r(0.0, 0.0, 1511.0, 983.0), 65, 45, min);
        assert_eq!(
            (odd.x.fract(), odd.w.fract(), odd.h.fract()),
            (0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn a_share_from_the_file_is_one_that_is_offered() {
        assert_eq!(share_of(100, &WIDTHS), 100);
        assert_eq!(share_of(0, &WIDTHS), 50);
        assert_eq!(share_of(47, &HEIGHTS), 45);
        assert_eq!(share_of(255, &HEIGHTS), 100);
    }

    #[test]
    fn a_free_area_is_cut_to_its_screen() {
        let work = r(0.0, 30.0, 3840.0, 1050.0);
        let right = r(1920.0, 0.0, 1920.0, 1080.0);
        assert_eq!(right.common(&work), Some(r(1920.0, 30.0, 1920.0, 1050.0)));
        assert_eq!(right.common(&r(0.0, 0.0, 100.0, 100.0)), None);
    }
}
