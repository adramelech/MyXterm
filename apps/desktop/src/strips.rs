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
//! [`Workspace::remove_tab`], which keep the strips' lengths right.

use super::*;
use gpui::AnyWindowHandle;

/// A window's identity for the hub, stable while it is open (a strip's index changes when a window before it closes).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) struct WinId(pub(super) u64);

impl WinId {
    /// The main window: it is never closed while the app runs (closing it quits).
    pub(crate) const MAIN: WinId = WinId(0);
}

/// The strip of the main window.
pub(super) const MAIN_STRIP: usize = 0;

/// One window's tabs (see the module comment).
pub(super) struct Strip {
    pub(super) win: WinId,
    /// The window that draws this strip.
    pub(super) handle: AnyWindowHandle,
    /// How many of `Workspace::tabs` belong to this strip.
    len: usize,
    /// The active tab, counted from the strip's first tab.
    active: usize,
}

impl Strip {
    pub(super) fn new(win: WinId, handle: AnyWindowHandle) -> Self {
        Self {
            win,
            handle,
            len: 0,
            active: 0,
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
        self.strips.iter().position(|s| s.handle == handle)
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

    /// The strip that holds tab `ti` (the last strip for an index past the end).
    pub(super) fn strip_of(&self, ti: usize) -> usize {
        let mut end = 0;
        for (s, strip) in self.strips.iter().enumerate() {
            end += strip.len;
            if ti < end {
                return s;
            }
        }
        self.strips.len().saturating_sub(1)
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

    /// Whether tab `ti` is the one its window shows.
    pub(super) fn is_shown(&self, ti: usize) -> bool {
        ti < self.tabs.len() && self.active_of(self.strip_of(ti)) == ti
    }

    /// Makes tab `ti` strip `s`'s active tab (clamped into the strip).
    pub(super) fn set_active(&mut self, s: usize, ti: usize) {
        let start = self.strip_start(s);
        if let Some(strip) = self.strips.get_mut(s) {
            strip.active = ti.saturating_sub(start).min(strip.len.saturating_sub(1));
        }
    }

    /// Adds `tab` at the end of strip `s`; returns its index in `tabs`.
    pub(super) fn push_tab(&mut self, s: usize, tab: Tab) -> usize {
        let at = self.strip_range(s).end;
        self.insert_tab(s, at, tab);
        at
    }

    /// Inserts `tab` into strip `s` at `at` (an index into `tabs`, clamped into the strip). The strip's active tab
    /// stays the same tab.
    pub(super) fn insert_tab(&mut self, s: usize, at: usize, tab: Tab) -> usize {
        let range = self.strip_range(s);
        let at = at.clamp(range.start, range.end);
        self.tabs.insert(at, tab);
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
        let tab = self.tabs.remove(ti);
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

    /// The tab `delta` steps from strip `s`'s active tab, wrapping round the strip (Next / Previous tab).
    pub(super) fn strip_step(&self, s: usize, delta: isize) -> usize {
        let r = self.strip_range(s);
        if r.is_empty() {
            return usize::MAX;
        }
        let n = r.len() as isize;
        let pos = (self.active_of(s) - r.start) as isize;
        r.start + (pos + delta).rem_euclid(n) as usize
    }

    /// ⌘1 … ⌘8: the `n`-th tab (from 0) of the window's own strip.
    pub(super) fn select_nth(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let r = self.strip_range(self.strip_in(window));
        if n < r.len() {
            self.activate(r.start + n, window, cx);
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
        let active = crate::tab_menu::move_item(&mut self.tabs, from, to, active);
        self.set_active(s, active);
    }
}

#[cfg(test)]
mod tests {
    /// Design 2a-2 / Fable: there is no implicit single strip. Nothing outside this file reads or writes the old
    /// `active` field, and only this file changes the tab list's length (so a strip's length is never stale).
    #[test]
    fn every_tab_list_change_goes_through_the_strips() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut bad = vec![];
        for e in std::fs::read_dir(dir).expect("src") {
            let p = e.expect("entry").path();
            if p.extension().is_none_or(|x| x != "rs")
                || p.file_name().is_some_and(|n| n == "strips.rs")
            {
                continue;
            }
            let src = std::fs::read_to_string(&p).expect("read");
            // Production code only: up to the first test module.
            let code = src
                .find("#[cfg(test)]\nmod ")
                .map_or(src.as_str(), |at| &src[..at]);
            let mut owner = "";
            for (n, line) in code.lines().enumerate() {
                if line.starts_with("impl") {
                    owner = line;
                }
                let l = line.trim_start();
                // Other types have an `active` of their own; only the workspace's code is checked.
                if l.starts_with("//") || !owner.contains(" Workspace {") {
                    continue;
                }
                for banned in [
                    "self.active ",
                    "self.active;",
                    "self.active)",
                    "self.active,",
                    "ws.active ",
                    "ws.active)",
                    "ws.active,",
                    "self.tabs.push(",
                    "self.tabs.insert(",
                    "self.tabs.remove(",
                    "ws.tabs.push(",
                    "ws.tabs.remove(",
                    "move_item(&mut self.tabs",
                ] {
                    if l.contains(banned) {
                        bad.push(format!("{}:{}: {}", p.display(), n + 1, l));
                    }
                }
            }
        }
        assert!(
            bad.is_empty(),
            "tab list changes outside the strips:\n{}",
            bad.join("\n")
        );
    }
}
