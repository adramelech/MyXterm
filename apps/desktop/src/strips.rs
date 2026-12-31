//! Issue #342 step 2a-2 (TAB_DETACH_342 §5.1): tabs are grouped into strips, one strip per window.
//!
//! `Workspace::tabs` stays the one list of every open tab, so a tab index means the same thing everywhere and a tab
//! moves between windows without any entity changing owner. The tabs are kept grouped by window: strip 0 (the main
//! window, with Hosts, Settings, Updates and Workspaces) first, then each detached window's strip. A strip is the run
//! of `len` tabs after the strips before it, and it has its own active tab.
//!
//! There is no implicit strip: "the active tab" is always asked of a strip ([`Workspace::active_of`]), found from the
//! window the user acts in ([`Workspace::strip_in`]) or from the tab an event is about ([`Workspace::strip_of`]).
//! Adding and removing tabs goes through [`Workspace::push_tab`], [`Workspace::insert_tab`] and
//! [`Workspace::remove_tab`], which keep the strips' lengths right. The list itself is a [`Tabs`]: outside this file
//! it can be read and its tabs changed in place, but not grown, shrunk or reordered, so that rule is checked by the
//! compiler (Fable S1).
//!
//! Inside a strip the Hosts tab is first, then the pinned tabs, then the others with every group together (APP-126):
//! [`Workspace::settle`] puts a strip in that order after every change (`myxterm-tab-groups` decides it).

use super::*;
use gpui::AnyWindowHandle;

/// A window's identity for the hub, stable while it is open (a strip's index changes when a window before it closes).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub(crate) struct WinId(pub(super) u64);

impl WinId {
    /// The main window: it is never closed while the app runs (closing it quits).
    pub(crate) const MAIN: WinId = WinId(0);
}

/// The strip of the main window.
pub(super) const MAIN_STRIP: usize = 0;

/// Every open tab, grouped by window (see the module comment). Read access, and each tab's own state, everywhere;
/// adding, removing and reordering only here.
pub(super) struct Tabs(Vec<Tab>);

impl Tabs {
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) fn get_mut(&mut self, i: usize) -> Option<&mut Tab> {
        self.0.get_mut(i)
    }

    pub(super) fn iter_mut(&mut self) -> std::slice::IterMut<'_, Tab> {
        self.0.iter_mut()
    }
}

impl std::ops::Deref for Tabs {
    type Target = [Tab];

    fn deref(&self) -> &[Tab] {
        &self.0
    }
}

impl std::ops::IndexMut<usize> for Tabs {
    fn index_mut(&mut self, i: usize) -> &mut Tab {
        &mut self.0[i]
    }
}

impl<I: std::slice::SliceIndex<[Tab]>> std::ops::Index<I> for Tabs {
    type Output = I::Output;

    fn index(&self, i: I) -> &I::Output {
        &self.0[i]
    }
}

impl<'a> IntoIterator for &'a Tabs {
    type Item = &'a Tab;
    type IntoIter = std::slice::Iter<'a, Tab>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// One window's tabs (see the module comment).
pub(super) struct Strip {
    pub(super) win: WinId,
    /// The window that draws this strip; `None` for a moment while a new window is being opened for it.
    pub(super) handle: Option<AnyWindowHandle>,
    /// How many of `Workspace::tabs` belong to this strip.
    len: usize,
    /// The active tab, counted from the strip's first tab.
    active: usize,
    /// A detached window's root focus (the main window's is `Workspace::focus`): where its keyboard rests when no
    /// tab content has it, so the window's actions still reach the workspace.
    pub(super) focus: Option<FocusHandle>,
    /// The OS title last given to a detached window (set again only when it changes).
    pub(super) title: String,
    /// What had the detached window's keyboard when it last drew (Fable M-2, `watch_focus`).
    pub(super) seen_focus: Option<gpui::WeakFocusHandle>,
    /// Where the list of tabs at the side is scrolled to (tab_list.rs).
    pub(super) list_scroll: gpui::UniformListScrollHandle,
    /// Where a detached window is, for the last session (window_restore.rs).
    pub(super) place: crate::window_geometry::Tracker,
    /// Only the panes are drawn (focus_view.rs).
    pub(super) focus_view: super::focus_view::FocusView,
}

impl Strip {
    pub(super) fn new(win: WinId, handle: Option<AnyWindowHandle>) -> Self {
        Self {
            win,
            handle,
            len: 0,
            active: 0,
            focus: None,
            title: String::new(),
            seen_focus: None,
            list_scroll: Default::default(),
            place: crate::window_geometry::Tracker::beside(None, None),
            focus_view: Default::default(),
        }
    }
}

impl Workspace {
    /// The strip drawn by `window`. A window that draws none (none exists in the app; a test's helper window) acts
    /// on the main window's.
    pub(super) fn strip_in(&self, window: &Window) -> usize {
        self.strip_of_handle(window.window_handle())
            .unwrap_or(MAIN_STRIP)
    }

    /// The strip drawn by the window `handle`, if any.
    pub(super) fn strip_of_handle(&self, handle: AnyWindowHandle) -> Option<usize> {
        self.strips.iter().position(|s| s.handle == Some(handle))
    }

    /// The strip of the window `win`, while it is open.
    pub(super) fn strip_ix(&self, win: WinId) -> Option<usize> {
        self.strips.iter().position(|s| s.win == win)
    }

    /// Where strip `s` starts in `tabs`.
    pub(super) fn strip_start(&self, s: usize) -> usize {
        self.strips[..s.min(self.strips.len())]
            .iter()
            .map(|s| s.len)
            .sum()
    }

    /// The indices in `tabs` of strip `s`'s tabs.
    pub(super) fn strip_range(&self, s: usize) -> std::ops::Range<usize> {
        let start = self.strip_start(s);
        start..start + self.strips.get(s).map_or(0, |s| s.len)
    }

    /// The strip that holds tab `ti`; the main window's for an index past the end (`usize::MAX` from an empty
    /// strip never picks a detached window, Fable S2).
    pub(super) fn strip_of(&self, ti: usize) -> usize {
        let mut end = 0;
        for (s, strip) in self.strips.iter().enumerate() {
            end += strip.len;
            if ti < end {
                return s;
            }
        }
        MAIN_STRIP
    }

    /// The active tab of strip `s`, as an index into `tabs`; `usize::MAX` (no tab) when the strip is empty.
    pub(super) fn active_of(&self, s: usize) -> usize {
        match self.strips.get(s) {
            Some(strip) if strip.len > 0 => self.strip_start(s) + strip.active.min(strip.len - 1),
            _ => usize::MAX,
        }
    }

    /// The active tab of the strip `window` draws.
    pub(super) fn active_in(&self, window: &Window) -> usize {
        self.active_of(self.strip_in(window))
    }

    /// Whether tab `ti` is the one its window shows. A hidden drop-down window shows none (TERM-101).
    pub(super) fn is_shown(&self, ti: usize) -> bool {
        let s = self.strip_of(ti);
        ti < self.tabs.len() && self.active_of(s) == ti && !self.strip_unseen(s)
    }

    /// Makes tab `ti` strip `s`'s active tab (clamped into the strip).
    pub(super) fn set_active(&mut self, s: usize, ti: usize) {
        let start = self.strip_start(s);
        if let Some(strip) = self.strips.get_mut(s) {
            strip.active = ti.saturating_sub(start).min(strip.len.saturating_sub(1));
        }
    }

    /// Adds `tab` at the end of strip `s` (a pinned one behind the pinned tabs); returns its index in `tabs`.
    pub(super) fn push_tab(&mut self, s: usize, tab: Tab) -> usize {
        let at = self.strip_range(s).end;
        let key = tab.key();
        let at = self.put_tab(s, at, tab);
        self.settle(s);
        self.tab_index(key).unwrap_or(at)
    }

    /// Inserts `tab` into strip `s` at `at` (an index into `tabs`, clamped into the strip), into the group of the tab
    /// before it. The strip's active tab stays the same tab. Returns its index in `tabs`.
    pub(super) fn insert_tab(&mut self, s: usize, at: usize, tab: Tab) -> usize {
        let key = tab.key();
        let at = self.put_tab(s, at, tab);
        let keys = self.strip_keys(s);
        self.groups.opened_beside(&keys, at - self.strip_start(s));
        self.settle(s);
        self.tab_index(key).unwrap_or(at)
    }

    /// The keys of strip `s`'s tabs, in order.
    pub(super) fn strip_keys(&self, s: usize) -> Vec<u64> {
        self.tabs[self.strip_range(s)]
            .iter()
            .map(Tab::key)
            .collect()
    }

    /// How many tabs at the start of strip `s` never move: Hosts.
    pub(super) fn strip_fixed(&self, s: usize) -> usize {
        let r = self.strip_range(s);
        usize::from(matches!(self.tabs.get(r.start), Some(Tab::Home)) && !r.is_empty())
    }

    /// Puts strip `s` in the order its pinned tabs and groups ask for.
    pub(super) fn settle(&mut self, s: usize) {
        let order = (self.groups).arrange(&self.strip_keys(s), self.strip_fixed(s));
        self.reorder(s, &order);
    }

    /// Reorders strip `s`: `order` has every place of the strip once. The active tab stays the same tab.
    pub(super) fn reorder(&mut self, s: usize, order: &[usize]) {
        let r = self.strip_range(s);
        if order.len() != r.len() || order.iter().copied().eq(0..r.len()) {
            return;
        }
        let active = self.active_of(s).wrapping_sub(r.start);
        let mut tabs: Vec<Option<Tab>> = self.tabs.0.drain(r.clone()).map(Some).collect();
        let sorted: Vec<Tab> = order
            .iter()
            .filter_map(|&i| tabs.get_mut(i).and_then(Option::take))
            .collect();
        debug_assert_eq!(sorted.len(), r.len(), "an order holds every tab once");
        // Never lose a tab, whatever the order was.
        let rest: Vec<Tab> = tabs.into_iter().flatten().collect();
        self.tabs
            .0
            .splice(r.start..r.start, sorted.into_iter().chain(rest));
        if let Some(at) = order.iter().position(|&i| i == active) {
            self.set_active(s, r.start + at);
        }
    }

    /// Inserts `tab` into strip `s` at `at` as it is: in the group it has, or in none.
    pub(super) fn put_tab(&mut self, s: usize, at: usize, tab: Tab) -> usize {
        let range = self.strip_range(s);
        let at = at.clamp(range.start, range.end);
        self.tabs.0.insert(at, tab);
        if let Some(strip) = self.strips.get_mut(s) {
            if strip.len > 0 {
                // A position left past the end by a removal means the last tab.
                strip.active = strip.active.min(strip.len - 1);
                if at - range.start <= strip.active {
                    strip.active += 1;
                }
            }
            strip.len += 1;
        }
        at
    }

    /// Takes tab `ti` out of its strip. The strip's active position is left as it was: the caller decides which tab
    /// is shown next, as it did before strips.
    pub(super) fn remove_tab(&mut self, ti: usize) -> Tab {
        let s = self.strip_of(ti);
        let tab = self.tabs.0.remove(ti);
        if let Some(strip) = self.strips.get_mut(s) {
            strip.len -= 1;
        }
        tab
    }

    /// The raw active position of strip `s` (from its first tab), for code that adjusts it after a removal.
    pub(super) fn active_pos(&self, s: usize) -> usize {
        self.strips.get(s).map_or(0, |s| s.active)
    }

    /// Sets the raw active position of strip `s` (see [`Self::active_pos`]).
    pub(super) fn set_active_pos(&mut self, s: usize, pos: usize) {
        if let Some(strip) = self.strips.get_mut(s) {
            strip.active = pos;
        }
    }

    /// The tab `delta` steps from strip `s`'s active tab, wrapping round the strip (Next / Previous tab). The tabs of a
    /// folded group are passed over.
    pub(super) fn strip_step(&self, s: usize, delta: isize) -> usize {
        let r = self.strip_range(s);
        if r.is_empty() {
            return usize::MAX;
        }
        let active = self.active_of(s);
        (self.groups)
            .next_shown(&self.strip_keys(s), active - r.start, delta)
            .map_or(active, |i| r.start + i)
    }

    /// The tabs strip `s` shows, as indices into `tabs`: those of a folded group only while one is the active tab.
    pub(super) fn shown_tabs(&self, s: usize) -> Vec<usize> {
        let r = self.strip_range(s);
        let keys = self.strip_keys(s);
        let active = self.active_of(s).checked_sub(r.start);
        (0..keys.len())
            .filter(|&i| self.groups.shown(&keys, i, active))
            .map(|i| r.start + i)
            .collect()
    }

    /// ⌘1 … ⌘8: the `n`-th tab (from 0) that the window's own strip shows.
    pub(super) fn select_nth(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(&i) = self.shown_tabs(self.strip_in(window)).get(n) {
            self.activate(i, window, cx);
        }
    }

    /// Moves tab `from` to `to` inside its strip (the strip's active tab stays the same tab).
    pub(super) fn move_in_strip(&mut self, from: usize, to: usize) {
        let s = self.strip_of(from);
        let range = self.strip_range(s);
        if !range.contains(&from) || range.is_empty() {
            return;
        }
        let to = to.clamp(range.start, range.end - 1);
        let active = self.active_of(s);
        let active = crate::tab_menu::move_item(&mut self.tabs.0, from, to, active);
        self.set_active(s, active);
    }
}
