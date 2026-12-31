//! The focus view (APP-003): full screen, with nothing but the tab's panes and their identity strips.
//!
//! The bars go when the window *is* full screen and come back when it no longer is, however that happened: where a window
//! has no frame its buttons are in those bars, and on macOS they lie over them. Marks that may never be hidden keep the
//! status bar (`marks_must_show`). Not kept for the next start.

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FocusView {
    #[default]
    Off,
    /// The system was asked for a full screen. Everything is still there.
    Asked,
    /// `was_full`: the window was full screen before, and stays so afterwards.
    On { was_full: bool },
}

impl FocusView {
    /// What it is once the window is, or isn't, full screen.
    fn seen(self, full: bool) -> Self {
        match (self, full) {
            (Self::Asked, true) => Self::On { was_full: false },
            (Self::On { .. }, false) => Self::Off,
            (same, _) => same,
        }
    }
}

impl Workspace {
    /// Whether strip `s` shows only its panes.
    pub(super) fn bare(&self, s: usize) -> bool {
        (self.strips.get(s)).is_some_and(|s| matches!(s.focus_view, FocusView::On { .. }))
    }

    /// Before strip `s` is drawn: follows its window into and out of the full screen.
    pub(super) fn settle_focus_view(&mut self, s: usize, window: &Window, cx: &mut Context<Self>) {
        let now = self.strips[s].focus_view.seen(window.is_fullscreen());
        if self.strips[s].focus_view != now {
            self.strips[s].focus_view = now;
            if self.bare(s) {
                self.focus_view_begins(s, cx);
            }
        }
    }

    fn focus_view_begins(&mut self, s: usize, cx: &mut Context<Self>) {
        self.bar_peek = false;
        // The keyboard may be in the sidebar that is gone.
        self.panel_closes(vec![self.strips[s].win]);
        let keys = crate::keybinds::label("a-focus-view");
        let text = if keys.is_empty() {
            tr!("Focus view. The command box has the way back.").into()
        } else {
            tr!("Focus view. {keys} leaves it.", keys = keys)
        };
        self.push_toast(text, cx);
    }

    pub(super) fn toggle_focus_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.strip_in(window);
        let full = window.is_fullscreen();
        self.strips[s].focus_view = match self.strips[s].focus_view {
            FocusView::Off if full => FocusView::On { was_full: true },
            FocusView::Off => {
                window.toggle_fullscreen();
                FocusView::Asked
            }
            FocusView::On { was_full: false } if full => {
                window.toggle_fullscreen();
                FocusView::Off
            }
            _ => FocusView::Off,
        };
        if self.bare(s) {
            self.focus_view_begins(s, cx);
        }
        cx.notify();
    }

    /// A sidebar or list the user asked for is seen: the bars of strip `s` are back, the window stays as it is.
    pub(super) fn bars_back(&mut self, s: usize) {
        if let Some(s) = self.strips.get_mut(s) {
            s.focus_view = FocusView::Off;
        }
    }

    /// Whether the status bar has a mark that is there wherever the app is: MyXterm runs as administrator, hands out
    /// files, lets AI agents in, or shows invented hosts.
    pub(super) fn marks_must_show(&self, cx: &App) -> bool {
        #[cfg(feature = "agents")]
        if self.agents_enabled {
            return true;
        }
        self.demo || myxterm_elevation::app_elevated() || self.serving(cx).is_some()
    }
}

#[cfg(test)]
#[path = "focus_view_tests.rs"]
mod tests;
