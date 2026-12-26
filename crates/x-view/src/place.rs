//! Where a window goes. Pure, so that every rule has a test.

/// What a window says about itself, as far as it matters here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hints {
    /// The size it has or asks for.
    pub size: (u16, u16),
    /// It belongs to another window (`WM_TRANSIENT_FOR`): a dialog.
    pub dialog: bool,
    /// Its largest size (`WM_NORMAL_HINTS`), when it named one.
    pub max: Option<(u16, u16)>,
}

/// Position and size on a `screen`. A normal window fills it, in each direction up to its own largest size; a dialog keeps
/// its size. What is smaller than the screen stands in the middle, and nothing is ever larger than the screen.
pub fn place(screen: (u16, u16), h: Hints) -> (i16, i16, u16, u16) {
    let one = |screen: u16, size: u16, max: Option<u16>| {
        let want = if h.dialog { size } else { screen };
        let len = max.filter(|m| *m > 0).map_or(want, |m| want.min(m));
        let len = len.clamp(1, screen.max(1));
        (((screen.max(1) - len) / 2) as i16, len)
    };
    let (x, w) = one(screen.0, h.size.0, h.max.map(|m| m.0));
    let (y, hh) = one(screen.1, h.size.1, h.max.map(|m| m.1));
    (x, y, w, hh)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (u16, u16) = (1000, 600);

    #[test]
    fn a_normal_window_fills_the_screen() {
        let h = Hints {
            size: (300, 200),
            ..Hints::default()
        };
        assert_eq!(place(SCREEN, h), (0, 0, 1000, 600));
    }

    #[test]
    fn a_dialog_keeps_its_size_in_the_middle_and_never_leaves_the_screen() {
        let mut h = Hints {
            size: (300, 200),
            dialog: true,
            max: None,
        };
        assert_eq!(place(SCREEN, h), (350, 200, 300, 200));
        h.size = (5000, 5000);
        assert_eq!(place(SCREEN, h), (0, 0, 1000, 600));
        h.size = (0, 0);
        assert_eq!(place(SCREEN, h).2, 1);
    }

    #[test]
    fn a_window_of_fixed_size_is_not_stretched() {
        let h = Hints {
            size: (400, 300),
            dialog: false,
            max: Some((400, 300)),
        };
        assert_eq!(place(SCREEN, h), (300, 150, 400, 300));
        let wide = Hints {
            max: Some((0, 100)),
            ..h
        };
        assert_eq!(place(SCREEN, wide), (0, 250, 1000, 100), "0 is no limit");
    }
}
