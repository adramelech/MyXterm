//! How a tab pill looks in each state (TAB_LOOK_R1 §1, the table of W2). The active tab is told by shape and weight, not
//! by a tint alone: a raised fill, a short accent mark inside the pill on its bottom edge, and a semibold title. Roles
//! only, no colours: the same table in every theme, but for the border's role and the mark's height in high contrast.

use crate::theme::{Theme, color};
use gpui::FontWeight;

/// The mark starts right of the environment band (x = 4 px) and ends before the pill's right edge, so it is never as
/// wide as the pill and never meets the band.
pub(crate) const MARK_LEFT: f32 = 12.0;
pub(crate) const MARK_RIGHT: f32 = 8.0;
/// The Hosts tab holds one 16 px icon and no band: its mark is centred under that.
pub(crate) const MARK_LEFT_HOME: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pill {
    /// `None`: nothing drawn (hover fills it).
    pub fill: Option<u32>,
    pub border: Option<u32>,
    /// The mark's role and height.
    pub mark: Option<(u32, f32)>,
    pub title: u32,
    pub weight: FontWeight,
    pub glyph: u32,
    /// Drawn without the pointer on the pill.
    pub close: bool,
}

/// `fresh`: output since an idle tab was last shown. `front`: this window has the keyboard; in the one behind, the
/// mark is neutral, so only one tab on the screen carries the accent (TAB_LOOK_R1 C4).
pub(crate) fn pill(t: Theme, active: bool, fresh: bool, exited: bool, front: bool) -> Pill {
    let hc = t == Theme::HighContrast;
    let title = match (exited, active || fresh) {
        (true, _) => color::TEXT_TERTIARY,
        (_, true) => color::TEXT,
        _ => color::TEXT_SECONDARY,
    };
    if active {
        return Pill {
            fill: Some(color::RAISED),
            border: Some(if hc {
                color::SEPARATOR_STRONG
            } else {
                color::BORDER
            }),
            mark: Some((
                if front {
                    color::ACCENT
                } else {
                    color::SEPARATOR_STRONG
                },
                if hc { 3.0 } else { 2.0 },
            )),
            title,
            weight: FontWeight::SEMIBOLD,
            glyph: color::TEXT_SECONDARY,
            close: true,
        };
    }
    Pill {
        fill: None,
        border: None,
        mark: None,
        title,
        weight: if fresh {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        },
        glyph: if fresh {
            color::TEXT_SECONDARY
        } else {
            color::TEXT_TERTIARY
        },
        close: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEMES: [Theme; 4] = [
        Theme::Dark,
        Theme::Light,
        Theme::HighContrast,
        Theme::Graphite,
    ];

    /// TAB_LOOK_R1 M4: the table, in every theme.
    #[test]
    fn the_active_tab_has_a_mark_and_a_semibold_title_in_every_theme() {
        for t in THEMES {
            let hc = t == Theme::HighContrast;
            let active = pill(t, true, false, false, true);
            assert_eq!(active.fill, Some(color::RAISED));
            assert_eq!(
                active.border,
                Some(if hc {
                    color::SEPARATOR_STRONG
                } else {
                    color::BORDER
                }),
                "{t:?}: no 3:1 border in Dark and Light"
            );
            assert_eq!(
                active.mark,
                Some((color::ACCENT, if hc { 3.0 } else { 2.0 }))
            );
            assert_eq!(
                (active.title, active.weight),
                (color::TEXT, FontWeight::SEMIBOLD)
            );
            let idle = pill(t, false, false, false, true);
            assert_eq!((idle.fill, idle.border, idle.mark), (None, None, None));
            assert_eq!(
                (idle.title, idle.weight, idle.close),
                (color::TEXT_SECONDARY, FontWeight::NORMAL, false)
            );
            let fresh = pill(t, false, true, false, true);
            assert_eq!(
                (fresh.title, fresh.weight),
                (color::TEXT, FontWeight::MEDIUM)
            );
            // Ended: the quiet title also when active; the weight and the mark stay.
            let ended = pill(t, true, false, true, true);
            assert_eq!(
                (ended.title, ended.weight, ended.mark),
                (color::TEXT_TERTIARY, FontWeight::SEMIBOLD, active.mark)
            );
            // The window behind: a neutral mark, nothing else changes.
            let behind = pill(t, true, false, false, false);
            assert_eq!(behind.mark.map(|m| m.0), Some(color::SEPARATOR_STRONG));
            assert_eq!(
                Pill {
                    mark: active.mark,
                    ..behind
                },
                active
            );
        }
    }
}
