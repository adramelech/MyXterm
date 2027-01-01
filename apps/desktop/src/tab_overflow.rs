//! Tab-bar overflow (APP_REVIEW_R1 #6): with 20-100 tabs the bar shows the tabs that fit at their minimum width,
//! always including the active one and the pinned Hosts tab, and a trailing "N open" button opens a filterable list
//! of every open tab. Pure, so the arithmetic is tested without a window.

use crate::app_settings::TabWidth;
use myxterm_l10n::{tr, trn};

/// A tab's minimum width at Normal width (it shrinks from 180 to this before any tab is moved out of the bar).
pub(crate) const TAB_MIN: f32 = 96.0;

/// How wide a tab is drawn for Settings › Tab width (issue #358): it shrinks from `max` to `min` before any tab is
/// moved out of the bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TabSize {
    pub min: f32,
    pub max: f32,
    /// A tab with a long name gets this much while the bar has room (`tab_fit::share`).
    pub longest: f32,
    /// The PROD label is a coloured dot (the tab's band and the identity strip stay as they are).
    pub dot: bool,
}

pub(crate) const fn tab_size(w: TabWidth) -> TabSize {
    match w {
        TabWidth::Compact => TabSize {
            min: 80.0,
            max: 140.0,
            longest: 140.0,
            dot: true,
        },
        TabWidth::Normal => TabSize {
            min: TAB_MIN,
            max: 180.0,
            longest: 420.0,
            dot: false,
        },
        TabWidth::Wide => TabSize {
            min: 120.0,
            max: 300.0,
            longest: 420.0,
            dot: false,
        },
    }
}
/// The gap after every tab (it carries the divider).
pub(crate) const TAB_GAP: f32 = 4.0;
/// The pinned Hosts tab (icon only).
pub(crate) const HOME_W: f32 = 32.0;
/// The "+" new-tab button.
pub(crate) const NEW_TAB_W: f32 = 28.0;
/// The arrow after "+" that opens its menu (issue #356).
pub(crate) const PLUS_MENU_W: f32 = 16.0;
/// The "N open" button with its chevron ("100 open" at 12 px, padding included).
pub(crate) const OVERFLOW_W: f32 = 84.0;

/// How many ordinary (not pinned) tabs of minimum width `min` fit in `avail` px once `fixed` px (padding, Hosts,
/// "+", the bar's tail and the overflow button) are taken. At least one, so the active tab is always shown.
#[cfg(test)]
pub(crate) fn capacity(avail: f32, fixed: f32, min: f32) -> usize {
    let room = avail - fixed;
    if room <= 0.0 {
        return 1;
    }
    ((room / (min + TAB_GAP)).floor() as usize).max(1)
}

/// The tab indices the bar draws, in order: the pinned tab (`pinned`, the Hosts tab) and a contiguous run of at
/// most `cap` other tabs that contains `active`. The run starts at the first tab unless the active tab is beyond
/// it, then it ends at the active tab. `None` when every tab fits (no overflow).
pub(crate) fn visible(
    n: usize,
    pinned: Option<usize>,
    active: usize,
    cap: usize,
) -> Option<Vec<usize>> {
    let others: Vec<usize> = (0..n).filter(|i| Some(*i) != pinned).collect();
    if others.len() <= cap {
        return None;
    }
    let cap = cap.max(1);
    let pos = others.iter().position(|i| *i == active).unwrap_or(0);
    let start = if pos < cap { 0 } else { pos + 1 - cap };
    let mut out: Vec<usize> = pinned.filter(|p| *p < n).into_iter().collect();
    out.extend_from_slice(&others[start..start + cap]);
    out.sort_unstable();
    Some(out)
}

/// How many of `mins` (tab minimum widths, in order) fit one after another in `room` px, each with its gap. At least
/// one.
fn count(mins: impl Iterator<Item = f32>, room: f32) -> usize {
    let mut used = 0.0;
    let mut n = 0;
    for m in mins {
        used += m + TAB_GAP;
        if used > room {
            break;
        }
        n += 1;
    }
    n.max(1)
}

/// The bar's plan at `avail` px with `fixed` px taken without the overflow button: `None` when every tab fits,
/// else the tabs to draw with room left for the button. `mins[i]` is tab `i`'s minimum width (the pinned tab's is
/// not used): a tab whose badges need more than the tab width's minimum is counted at its own (BUG-146).
pub(crate) fn plan(
    mins: &[f32],
    pinned: Option<usize>,
    active: usize,
    avail: f32,
    fixed: f32,
) -> Option<Vec<usize>> {
    let n = mins.len();
    let others: Vec<usize> = (0..n).filter(|i| Some(*i) != pinned).collect();
    let cost = |i: &usize| mins[*i];
    visible(
        n,
        pinned,
        active,
        count(others.iter().map(cost), avail - fixed),
    )?;
    let room = avail - fixed - OVERFLOW_W;
    let cap = count(others.iter().map(cost), room);
    let pos = others.iter().position(|i| *i == active).unwrap_or(0);
    // The run starts at the first tab unless the active one is beyond it: then it ends at the active tab, and holds
    // what fits counting back from there.
    let cap = if pos < cap {
        cap
    } else {
        count(others[..=pos].iter().rev().map(cost), room)
    };
    visible(n, pinned, active, cap)
}

/// The overflow button's text: every open tab, Hosts not counted.
pub(crate) fn label(open: usize) -> String {
    tr!("{open} open", open = open)
}

/// The overflow button's tooltip.
pub(crate) fn tooltip(open: usize, shown: usize) -> String {
    let hidden = open.saturating_sub(shown);
    trn!(
        n = open,
        one = "{n} open tabs, {hidden} not shown here: list and filter them",
        other = "{n} open tabs, {hidden} not shown here: list and filter them",
        hidden = hidden
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_counts_tabs_at_their_minimum_width() {
        assert_eq!(capacity(1000.0, 200.0, TAB_MIN), 8); // 800 / 100
        assert_eq!(capacity(1000.0, 1200.0, TAB_MIN), 1);
        assert_eq!(capacity(250.0, 200.0, TAB_MIN), 1);
    }

    /// Issue #358: Normal keeps today's sizes; Compact fits more tabs and shows the PROD dot; Wide fits longer names.
    #[test]
    fn tab_width_sets_the_sizes_and_how_many_tabs_fit() {
        let [compact, normal, wide] = TabWidth::ALL.map(tab_size);
        assert_eq!((normal.min, normal.max, normal.dot), (96.0, 180.0, false));
        assert!(compact.dot && !wide.dot);
        assert!(compact.max < normal.max && normal.max < wide.max);
        for s in [compact, normal, wide] {
            assert!(s.min < s.max);
        }
        let fit = |s: TabSize| capacity(1200.0, 200.0, s.min);
        assert!(fit(compact) > fit(normal) && fit(normal) > fit(wide));
        assert_eq!(fit(normal), 10);
        assert_eq!(fit(compact), 11); // 1000 / 84
        assert_eq!(fit(wide), 8); // 1000 / 124
    }

    #[test]
    fn everything_fits_means_no_overflow() {
        assert_eq!(visible(5, Some(0), 3, 4), None);
        assert_eq!(visible(5, Some(0), 3, 10), None);
    }

    #[test]
    fn overflow_keeps_hosts_and_starts_at_the_first_tab() {
        assert_eq!(visible(30, Some(0), 2, 4), Some(vec![0, 1, 2, 3, 4]));
        assert_eq!(visible(30, Some(0), 0, 4), Some(vec![0, 1, 2, 3, 4]));
    }

    #[test]
    fn the_active_tab_is_always_drawn() {
        for active in 0..30 {
            let v = visible(30, Some(0), active, 4).expect("overflow");
            assert!(v.contains(&active), "{active}: {v:?}");
            assert!(v.contains(&0), "Hosts is pinned");
            assert_eq!(v.len(), 5);
            assert!(v.windows(2).all(|w| w[0] < w[1]));
        }
        assert_eq!(visible(30, Some(0), 29, 4), Some(vec![0, 26, 27, 28, 29]));
        // Even when only one tab fits.
        assert_eq!(visible(30, Some(0), 17, 1), Some(vec![0, 17]));
        assert_eq!(visible(30, Some(0), 17, 0), Some(vec![0, 17]));
    }

    #[test]
    fn plan_reserves_the_button_only_when_tabs_overflow() {
        // 8 tabs fit in 800 px: no button, nothing hidden.
        assert_eq!(plan(&[TAB_MIN; 9], Some(0), 3, 1000.0, 200.0), None);
        // 9 don't: the button takes its room, so one fewer tab is drawn.
        let v = plan(&[TAB_MIN; 10], Some(0), 3, 1000.0, 200.0).expect("overflow");
        assert_eq!(v.len(), 1 + capacity(1000.0, 200.0 + OVERFLOW_W, TAB_MIN));
        assert!(v.contains(&3));
    }

    /// BUG-146: a tab wider than the minimum (its badges whole) is counted at its own width, so the bar never draws
    /// more tabs than fit; the active tab is still always drawn.
    #[test]
    fn plan_counts_each_tab_at_its_own_minimum() {
        // Hosts and 10 tabs; tab 2 needs 196 px (two of the others). 800 px of room: 8 tabs at 100 px, 7 with it.
        let mut mins = [TAB_MIN; 11];
        mins[2] = 196.0;
        assert_eq!(plan(&[TAB_MIN; 9], Some(0), 3, 1000.0, 200.0), None);
        let mut nine = [TAB_MIN; 9];
        nine[2] = 196.0;
        // 8 tabs, one of them double: 900 px needed, 800 there.
        assert!(plan(&nine, Some(0), 3, 1000.0, 200.0).is_some());
        // With the button (84 px): 716 px, so 6 tabs from the first (tab 2 counts double).
        let v = plan(&mins, Some(0), 3, 1000.0, 200.0).expect("overflow");
        assert_eq!(v, vec![0, 1, 2, 3, 4, 5, 6]);
        // The active tab at the end: the run ends there and counts back (the double tab is not in it).
        let v = plan(&mins, Some(0), 10, 1000.0, 200.0).expect("overflow");
        assert_eq!(v, vec![0, 4, 5, 6, 7, 8, 9, 10]);
        // Active and wider than the room: still drawn.
        let v = plan(&mins, Some(0), 2, 200.0, 150.0).expect("overflow");
        assert_eq!(v, vec![0, 2]);
    }

    #[test]
    fn works_without_a_pinned_tab() {
        assert_eq!(visible(10, None, 9, 3), Some(vec![7, 8, 9]));
    }

    #[test]
    fn label_and_tooltip() {
        assert_eq!(label(24), "24 open");
        assert!(tooltip(24, 6).starts_with("24 open tabs, 18 not shown here"));
    }
}
