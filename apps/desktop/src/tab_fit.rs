//! How narrow a tab pill may get (BUG-146): its badges keep their full width and the title gives way.
//!
//! A pill shrinks from its tab-width maximum towards a minimum when the bar is crowded (`tab_overflow`). Before
//! BUG-146 that minimum was one number per tab width (96 px at Normal) whatever the pill held, so a tab with two
//! panes and an ADMIN shell (count chip, ADMIN plate, close button) was cut at its right end: the ADMIN plate lost
//! its last letters. Now a pill's minimum is at least what its fixed parts need, measured in their font, with a
//! small floor for the title; only the title (ellipsized) is cut. Widths are logical px: the interface size scales
//! them and the bar together (`myxterm-ui-scale`), so a floor decided here holds at 100 % and at 200 %.

use crate::strip_fit::{Face, Measure};
use crate::theme::{self, size};

/// The pill's padding (left, right) and the gap between its parts, as `workspace::tab_bar` draws it.
pub(crate) const PAD_LEFT: f32 = 12.0;
pub(crate) const PAD_RIGHT: f32 = 6.0;
pub(crate) const GAP: f32 = 6.0;
/// The active pill's 1 px border, each side (the layout counts it inside the pill's width).
const BORDER: f32 = 2.0;
/// The tab's kind icon, and the close button.
const ICON: f32 = 16.0;
const CLOSE: f32 = 18.0;
/// The least of the title that stays: the ellipsis and about a character (a plain Compact tab keeps its 80 px).
pub(crate) const TITLE_FLOOR: f32 = 12.0;
/// The pane-count chip: 4 px each side, never narrower than 16 px.
const CHIP_PAD: f32 = 8.0;
const CHIP_MIN: f32 = 16.0;
/// A plate: 5 px each side; a tinted plate without tints (high contrast) is a 2 px outline.
const PLATE_PAD: f32 = 10.0;
const PLATE_BORDER: f32 = 4.0;
/// The compact PROD dot and the state glyphs after the title.
const DOT: f32 = 8.0;
const EXITED: f32 = 14.0;
const SMALL_GLYPH: f32 = 12.0;
/// Between the multi-input glyph and its count.
pub(crate) const MULTI_GAP: f32 = 2.0;
/// One px per shaped string: layout rounding must never cut a plate's last pixel.
const SLACK: f32 = 1.0;

/// How the tab shows PROD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prod {
    No,
    /// The tinted PROD plate (Normal and Wide tab widths).
    Plate,
    /// The 8 px dot (Compact tab width).
    Dot,
}

/// What a tab pill shows besides its title.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Parts {
    /// Panes in the tab: a count chip from 2.
    pub panes: usize,
    pub prod: Prod,
    pub admin: bool,
    /// A pane is watch only (SAFE-002).
    pub locked: bool,
    /// A pane is recorded (REC-001).
    pub recording: bool,
    /// Files as root is on in a pane (SFTP-101).
    pub root: bool,
    pub exited: bool,
    pub cold: bool,
    /// A sign-in card waits (the key glyph).
    pub waiting: bool,
    /// Multi-input is on: its glyph and how many panes receive (MULTI_HOST_SPLIT.md §3b).
    pub multi: Option<usize>,
}

impl Parts {
    /// Nothing but the title is shown, so the close button may lie over the title's end under the pointer.
    pub fn plain(&self) -> bool {
        let Parts {
            panes,
            prod,
            admin,
            locked,
            recording,
            root,
            exited,
            cold,
            waiting,
            multi,
        } = *self;
        panes <= 1
            && matches!(prod, Prod::No)
            && !(admin || locked || recording || root || exited || cold || waiting)
            && multi.is_none()
    }
}

/// The least width a pill with `p` is drawn in: padding, border, icon, the title's floor, every badge whole and the
/// close button, with their gaps.
pub(crate) fn floor(m: &mut impl Measure, p: &Parts) -> f32 {
    let mut items: [f32; 13] = [0.0; 13];
    let mut n = 0;
    let mut push = |w: f32| {
        items[n] = w;
        n += 1;
    };
    push(ICON);
    push(TITLE_FLOOR);
    if p.panes > 1 {
        let digits = m.width(&p.panes.to_string(), Face::Mono, size::TAG);
        push((digits + CHIP_PAD).max(CHIP_MIN) + SLACK);
    }
    match p.prod {
        Prod::No => {}
        Prod::Plate => {
            let border = if theme::tints() { 0.0 } else { PLATE_BORDER };
            push(m.width("PROD", Face::Semibold, size::TAG) + PLATE_PAD + border + SLACK);
        }
        Prod::Dot => push(DOT),
    }
    if p.admin {
        push(m.width(crate::admin::TAG, Face::Bold, size::TAG) + PLATE_PAD + SLACK);
    }
    if p.locked {
        let border = if theme::tints() { 0.0 } else { PLATE_BORDER };
        let tag = crate::terminal_view::LOCKED_TAG;
        push(m.width(tag, Face::Semibold, size::TAG) + PLATE_PAD + border + SLACK);
    }
    if p.recording {
        let border = if theme::tints() { 0.0 } else { PLATE_BORDER };
        let tag = crate::strip_fit::words::recording();
        push(m.width(tag, Face::Semibold, size::TAG) + PLATE_PAD + border + SLACK);
    }
    if p.root {
        let tag = crate::files_panel::as_root::TAB_TAG;
        push(m.width(tag, Face::Bold, size::TAG) + PLATE_PAD + PLATE_BORDER + SLACK);
    }
    if p.exited {
        push(EXITED);
    }
    if p.cold {
        push(SMALL_GLYPH);
    }
    if p.waiting {
        push(SMALL_GLYPH);
    }
    if let Some(r) = p.multi {
        push(SMALL_GLYPH + MULTI_GAP + m.width(&r.to_string(), Face::Mono, size::TAG) + SLACK);
    }
    push(CLOSE);
    let parts: f32 = items[..n].iter().sum();
    PAD_LEFT + PAD_RIGHT + BORDER + parts + GAP * (n - 1) as f32
}

/// The pill's minimum width: the tab width's minimum, or more when its badges need it.
pub(crate) fn min_width(m: &mut impl Measure, tab_min: f32, p: &Parts) -> f32 {
    tab_min.max(floor(m, p))
}

/// The widths a pill may have, in the order in which the bar's room is given out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Room {
    /// It never gets less.
    pub min: f32,
    /// Its whole title fits, or as much of it as a tab may take.
    pub whole: f32,
    /// The usual width of a tab, or `whole` if that is more.
    pub full: f32,
}

impl Room {
    /// For something that has one width.
    pub fn fixed(w: f32) -> Room {
        Room {
            min: w,
            whole: w,
            full: w,
        }
    }

    /// A pill with the badges `p` whose title is `title` px wide; `min` is its [`min_width`].
    pub fn of(
        m: &mut impl Measure,
        s: &crate::tab_overflow::TabSize,
        min: f32,
        p: &Parts,
        title: f32,
    ) -> Room {
        let whole = floor(m, p) - TITLE_FLOOR + title + SLACK;
        let whole = whole.min(s.longest).max(min);
        Room {
            min,
            whole,
            full: whole.max(s.max),
        }
    }
}

/// Sets each width in `out` so that together they fill `room` (gaps not counted) and no more: first the whole titles,
/// where the longest gives way first, then the tabs' usual width. Nothing is allocated.
pub(crate) fn share(tabs: &[Room], room: f32, out: &mut [f32]) {
    let sum = |f: &dyn Fn(&Room) -> f32| tabs.iter().map(f).sum::<f32>();
    let titles_fit = sum(&|t| t.whole) <= room;
    let at = |t: &Room, level: f32| {
        if titles_fit {
            level.clamp(t.whole, t.full)
        } else {
            level.clamp(t.min, t.whole)
        }
    };
    let (mut lo, mut hi) = (0.0, tabs.iter().fold(0.0, |a: f32, t| a.max(t.full)));
    if sum(&|t| at(t, hi)) <= room {
        lo = hi;
    }
    // Twenty halvings of some hundred px are far below a pixel.
    for _ in 0..20 {
        let mid = (lo + hi) / 2.0;
        if sum(&|t| at(t, mid)) <= room {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    for (w, t) in out.iter_mut().zip(tabs) {
        *w = at(t, lo);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(tabs: &[(f32, f32, f32)], room: f32) -> Vec<i32> {
        let tabs: Vec<Room> = (tabs.iter())
            .map(|&(min, whole, full)| Room { min, whole, full })
            .collect();
        let mut out = vec![0.0; tabs.len()];
        share(&tabs, room, &mut out);
        out.iter().map(|w| w.round() as i32).collect()
    }

    /// Whole names while there is room: a long one takes what the short ones don't need, and gives way first.
    #[test]
    fn long_names_take_the_room_that_is_left() {
        let short = (96.0, 110.0, 180.0);
        let long = (96.0, 320.0, 320.0);
        assert_eq!(shared(&[short, long], 1000.0), [180, 320], "room for all");
        // The short one gives its empty part first.
        assert_eq!(shared(&[short, long], 460.0), [140, 320]);
        assert_eq!(shared(&[short, long], 400.0), [110, 290]);
        assert_eq!(shared(&[short, long, long], 510.0), [110, 200, 200]);
        assert_eq!(shared(&[short, long], 100.0), [96, 96], "never less");
        // Without long names all are alike, as before.
        assert_eq!(shared(&[short; 3], 420.0), [140; 3]);
        assert_eq!(shared(&[short; 3], 9000.0), [180; 3]);
        assert_eq!(shared(&[], 100.0), [0; 0]);
        let label = (60.0, 60.0, 60.0);
        assert_eq!(shared(&[label, long], 300.0), [60, 240]);
    }

    /// Compact stays compact, and no tab takes the whole bar.
    #[test]
    fn a_name_has_a_longest_width() {
        for s in crate::app_settings::TabWidth::ALL.map(tab_size) {
            let r = |title| Room::of(&mut Fixed, &s, s.min, &PLAIN, title);
            assert_eq!(r(9000.0).full, s.longest);
            assert_eq!((r(10.0).min, r(10.0).full), (s.min, s.max));
            let w = r(60.0).whole;
            assert!(w >= s.min && w < s.max, "{s:?}: {w}");
        }
        assert_eq!(
            tab_size(crate::app_settings::TabWidth::Compact).longest,
            140.0
        );
    }
    use crate::strip_fit::tests::Fixed;
    use crate::tab_overflow::{TAB_MIN, tab_size};

    const PLAIN: Parts = Parts {
        panes: 1,
        prod: Prod::No,
        admin: false,
        locked: false,
        recording: false,
        root: false,
        exited: false,
        cold: false,
        waiting: false,
        multi: None,
    };

    /// BUG-146 (QA, Windows 10 at 200 %): a split tab with an ADMIN shell needs more than the bar's 96 px minimum for
    /// its chip, ADMIN plate and close button; its pill now stops shrinking there, so the plate keeps its full width
    /// and the title is what gives way.
    #[test]
    fn a_split_admin_tab_keeps_its_badges_whole() {
        let split_admin = Parts {
            panes: 2,
            admin: true,
            ..PLAIN
        };
        let w = floor(&mut Fixed, &split_admin);
        let admin = Fixed.width(crate::admin::TAG, Face::Bold, size::TAG) + PLATE_PAD;
        let chip = (Fixed.width("2", Face::Mono, size::TAG) + CHIP_PAD).max(CHIP_MIN);
        // Everything but the title, whole, and the title's floor.
        let badges = PAD_LEFT + PAD_RIGHT + BORDER + ICON + chip + admin + CLOSE + 4.0 * GAP;
        assert!(w >= badges + TITLE_FLOOR, "{w} < {badges} + title");
        assert!(w > TAB_MIN, "the old minimum clipped it: {w}");
        assert_eq!(min_width(&mut Fixed, TAB_MIN, &split_admin), w);
        // At every tab width the pill's minimum holds the badges.
        for s in crate::app_settings::TabWidth::ALL.map(tab_size) {
            assert!(min_width(&mut Fixed, s.min, &split_admin) >= badges + TITLE_FLOOR);
        }
    }

    /// A plain tab keeps the tab width's minimum: nothing about the bar changes without badges.
    #[test]
    fn a_plain_tab_keeps_the_tab_width_minimum() {
        for s in crate::app_settings::TabWidth::ALL.map(tab_size) {
            assert_eq!(min_width(&mut Fixed, s.min, &PLAIN), s.min, "{s:?}");
        }
    }

    /// Each badge adds its own width and one gap, so more badges never fit in less.
    #[test]
    fn every_badge_counts() {
        let base = floor(&mut Fixed, &PLAIN);
        let all = Parts {
            panes: 12,
            prod: Prod::Plate,
            admin: true,
            locked: true,
            recording: true,
            root: true,
            exited: true,
            cold: true,
            waiting: true,
            multi: Some(3),
        };
        let mut prev = base;
        for p in [
            Parts { panes: 2, ..PLAIN },
            Parts {
                panes: 2,
                prod: Prod::Dot,
                ..PLAIN
            },
            Parts {
                panes: 2,
                prod: Prod::Plate,
                ..PLAIN
            },
            Parts {
                panes: 2,
                prod: Prod::Plate,
                admin: true,
                ..PLAIN
            },
            Parts {
                panes: 2,
                prod: Prod::Plate,
                admin: true,
                multi: Some(2),
                ..PLAIN
            },
            Parts {
                panes: 2,
                prod: Prod::Plate,
                admin: true,
                locked: true,
                multi: Some(2),
                ..PLAIN
            },
            Parts {
                panes: 2,
                prod: Prod::Plate,
                admin: true,
                locked: true,
                recording: true,
                multi: Some(2),
                ..PLAIN
            },
            all,
        ] {
            let w = floor(&mut Fixed, &p);
            assert!(w > prev, "{p:?}: {w} <= {prev}");
            prev = w;
        }
    }
}
