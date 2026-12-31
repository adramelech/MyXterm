//! Issue #342: the windows beside the main one come back with their tabs: at the next start and when a workspace is
//! opened.
//!
//! Their tabs come back as the main window's do (WS-001): cold, nothing connects, local shells start when shown. The
//! windows open where they were, if that display is there (REG-049), and none of them takes the keyboard: the main
//! window keeps it.

use super::strips::{MAIN_STRIP, Strip, WinId};
use super::tab_window::{TabWindow, detached_options};
use super::*;
use crate::window_geometry as wg;
use myxterm_sessions::workspaces::{SavedPlace, SavedTab, SavedWindow, SavedWorkspace, WindowMode};

/// `p` as the file keeps it.
fn to_file(p: &wg::Saved) -> SavedPlace {
    let whole = |v: f32| v.round() as i32;
    SavedPlace {
        x: whole(p.x),
        y: whole(p.y),
        width: whole(p.width),
        height: whole(p.height),
        mode: match p.mode {
            wg::Mode::Normal => WindowMode::Normal,
            wg::Mode::Maximized => WindowMode::Maximized,
            wg::Mode::Fullscreen => WindowMode::Fullscreen,
        },
        display: p.display.clone(),
    }
}

/// The file's place; `wg::place` checks it.
fn from_file(p: &SavedPlace) -> wg::Saved {
    wg::Saved {
        x: p.x as f32,
        y: p.y as f32,
        width: p.width as f32,
        height: p.height as f32,
        mode: match p.mode {
            WindowMode::Normal => wg::Mode::Normal,
            WindowMode::Maximized => wg::Mode::Maximized,
            WindowMode::Fullscreen => wg::Mode::Fullscreen,
        },
        display: p.display.clone(),
    }
}

/// The windows made while a file's tabs come back: which strip each got.
#[derive(Default)]
pub(super) struct Windows(std::collections::HashMap<usize, WinId>);

impl Workspace {
    /// Whether tab `i` can be in a window beside the main one: a terminal, or one that will be when it connects.
    pub(super) fn stays_beside(&self, i: usize) -> bool {
        match self.tabs.get(i) {
            Some(Tab::Terminal(_)) => true,
            Some(Tab::Cold(t)) => !self.opens_files(t) && self.terminals_only(&t.saved),
            _ => false,
        }
    }

    /// Whether every pane of `t` opens a terminal here. A session that is gone is one: its card says so anywhere.
    fn terminals_only(&self, t: &SavedTab) -> bool {
        (t.panes.iter())
            .filter_map(|p| self.saved_entry(p.session.as_deref()?))
            .all(|e| !matches!(e.kind, Kind::Rdp | Kind::Vnc | Kind::Web) && !e.opens_files())
    }

    /// The window of strip `win` moved, resized or was shown.
    pub(super) fn strip_moved(&mut self, win: WinId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.strip_ix(win) else {
            return;
        };
        let place = &mut self.strips[s].place;
        if window.is_visible() {
            place.shown(window);
        }
        let before = place.now().cloned();
        if place.look(window, cx) && place.now() != before.as_ref() {
            self.tabs_changed(cx);
        }
    }

    /// The windows beside the main one that `tabs` (each with its place in `Workspace::tabs`) are in. The drop-down
    /// terminal's isn't one: its tabs come back in the main window.
    pub(super) fn windows_of(&self, tabs: &mut [(usize, SavedTab)]) -> Vec<SavedWindow> {
        let mut out = Vec::new();
        for s in MAIN_STRIP + 1..self.strips.len() {
            if self.strip_is_drop(s) {
                continue;
            }
            let (range, shown) = (self.strip_range(s), self.active_of(s));
            let mut active = None;
            for (at, (i, tab)) in tabs.iter_mut().enumerate() {
                if range.contains(i) {
                    tab.window = Some(out.len());
                    if active.is_none() || *i == shown {
                        active = Some(at);
                    }
                }
            }
            if let Some(active) = active {
                out.push(SavedWindow {
                    active,
                    place: self.strips[s].place.now().map(to_file),
                });
            }
        }
        out
    }

    /// The strip tab `t` of `w` comes back in; its window is opened by [`Self::open_windows_back`].
    pub(super) fn strip_back(
        &mut self,
        t: &SavedTab,
        w: &SavedWorkspace,
        made: &mut Windows,
    ) -> usize {
        let Some(n) = (t.window).filter(|n| *n < w.windows.len() && self.terminals_only(t)) else {
            return MAIN_STRIP;
        };
        if let Some(s) = made.0.get(&n).and_then(|win| self.strip_ix(*win)) {
            return s;
        }
        let win = WinId(self.next_win);
        self.next_win += 1;
        made.0.insert(n, win);
        self.strips.push(Strip::new(win, None));
        self.strips.len() - 1
    }

    /// Opens the windows of `made`, each showing the tab it showed (`keys`: the new tabs by their place in `w`).
    pub(super) fn open_windows_back(
        &mut self,
        w: &SavedWorkspace,
        made: Windows,
        keys: &[Option<u64>],
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if made.0.is_empty() {
            return;
        }
        let mut wins: Vec<(usize, WinId)> = made.0.into_iter().collect();
        wins.sort_unstable();
        for (n, win) in &wins {
            let shown =
                (keys.get(w.windows[*n].active).copied().flatten()).and_then(|k| self.tab_index(k));
            if let (Some(i), Some(s)) = (shown, self.strip_ix(*win))
                && self.strip_of(i) == s
            {
                self.set_active(s, i);
            }
        }
        let places: Vec<Option<wg::Saved>> = (wins.iter())
            .map(|(n, _)| w.windows[*n].place.as_ref().map(from_file))
            .collect();
        let at = window.bounds().origin;
        let main = (at.x.as_f32(), at.y.as_f32());
        let hub = cx.entity();
        // Outside the hub's update: opening a window draws it at once.
        App::defer(cx, move |cx| {
            let (screens, primary) = wg::screens(cx);
            let min = wg::min_size(myxterm_ui_scale::current(cx));
            let chrome = wg::Chrome::platform();
            let found = wg::place_all(&places, Some(main), &screens, primary, chrome, min);
            for ((_, win), p) in wins.into_iter().zip(found) {
                open_back(&hub, win, &p, cx);
            }
            // They opened in front of the main window, which has the keyboard.
            let main = hub.read(cx).main;
            let _ = main.update(cx, |_, window, _| window.activate_window());
        });
    }

    /// The window of strip `win` is open again: its tabs enter it. Its keyboard rests on the tab it shows, for when the
    /// user comes to it.
    fn window_back(
        &mut self,
        win: WinId,
        later: Option<wg::Mode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.strip_ix(win) else {
            return;
        };
        self.strips[s].place = wg::Tracker::beside(None, later);
        for i in self.strip_range(s) {
            self.enter_tab(i, window, cx);
        }
        let i = self.active_of(s);
        self.activate(i, window, cx);
        self.strip_moved(win, window, cx);
        cx.notify();
    }
}

fn open_back(hub: &Entity<Workspace>, win: WinId, p: &wg::Placement, cx: &mut App) {
    // Closed meanwhile, or its tabs are gone.
    if hub.read(cx).strip_ix(win).is_none() {
        return;
    }
    let (bounds, later) = wg::to_open(p, cx);
    let display = (p.screen).and_then(|i| cx.displays().get(i).map(|d| d.id()));
    let title = hub.read(cx).detached_title_of(win, cx);
    let options = gpui::WindowOptions {
        focus: false,
        ..detached_options(title, bounds, display)
    };
    let h = hub.clone();
    #[cfg(test)]
    let opened = if super::tab_window::hooks::FAIL_NEXT_WINDOW.with(|f| f.replace(false)) {
        Err("test".to_owned())
    } else {
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| TabWindow::new(h, win, window, cx))
        })
        .map_err(|e| e.to_string())
    };
    #[cfg(not(test))]
    let opened = cx
        .open_window(options, move |window, cx| {
            cx.new(|cx| TabWindow::new(h, win, window, cx))
        })
        .map_err(|e| e.to_string());
    match opened {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, cx| {
                hub.update(cx, |ws, cx| ws.window_back(win, later, window, cx))
            });
        }
        Err(e) => hub.update(cx, |ws, cx| {
            ws.strip_to_main(win, cx);
            ws.banner = Some(tr!(
                "Couldn't open a window again ({error}). Its tabs are in the main window.",
                error = e
            ));
        }),
    }
}

#[cfg(test)]
#[path = "window_restore_tests.rs"]
mod tests;
