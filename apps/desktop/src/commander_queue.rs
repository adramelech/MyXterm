//! The queue under the panels of a Commander as a place for the keyboard (S3 stage 2b review, S6): its rows with an
//! action are reached with Shift+Tab from a list and with the arrows, Enter does what the row's link does, Escape stops
//! a rename or goes back to the list. A child of `commander.rs`.

use super::{CommanderView, HISTORY_ROWS, HISTORY_SHOWN, Side};
use crate::file_conn::{Outcome, Step};
use crate::files_panel::combo;
use gpui::{Context, FocusHandle, KeyDownEvent, Window};
use myxterm_file_login::Leftover;
use myxterm_l10n::tr;

/// A row that something can be done about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum QueueRow {
    /// A rename on the server, by its generation: Stop.
    Rename(u64),
    /// Parts of an unfinished upload, by its ID: Remove.
    Leftover(String),
    /// A running transfer: Cancel.
    Active(u64),
    /// One that ended: Retry or Show.
    Done(u64),
}

pub(super) struct QueueKeys {
    pub focus: FocusHandle,
    /// The row the keyboard is on. It stays on *this* row: when it goes away nothing is selected, and Enter does
    /// nothing until an arrow was pressed.
    pub at: Option<QueueRow>,
    /// "Remove" was pressed once on this upload: its row says what the second press can cost.
    pub armed: Option<String>,
    /// The selected row has to be scrolled to with the next draw.
    pub moved: std::cell::Cell<bool>,
    /// It was asked to move from this place: the engine's answer comes later, and then it is scrolled to.
    pub follows: std::cell::Cell<Option<usize>>,
}

impl QueueKeys {
    pub(super) fn new(cx: &mut gpui::App) -> QueueKeys {
        QueueKeys {
            focus: cx.focus_handle(),
            at: None,
            armed: None,
            moved: Default::default(),
            follows: Default::default(),
        }
    }

    fn select(&mut self, row: Option<QueueRow>) {
        self.armed = None;
        self.at = row;
        self.moved.set(true);
        self.follows.set(None);
    }

    /// Whether to scroll to the selected row, which is at `now` of the rows with an action.
    pub(super) fn scrolls(&self, now: Option<usize>) -> bool {
        let went = self.follows.get().is_some_and(|from| now != Some(from));
        if went {
            self.follows.set(None);
        }
        self.moved.take() | went
    }
}

/// What a leftover's row says. `connected`: this tab is connected to the server the parts are on. Only then, and only
/// for one the engine watches, it is promised that they go away by themselves.
pub(super) fn leftover_text(l: &Leftover, connected: bool, armed: bool) -> String {
    if !connected {
        return tr!(
            "parts of an unfinished upload may still take paid space on {server}: connect to it to remove them",
            server = l.server
        );
    }
    if l.removing {
        return tr!("removing the parts of an unfinished upload\u{2026}").into();
    }
    if armed {
        return tr!(
            safety,
            "if the server is still finishing this upload, the file won't appear: press Remove again"
        )
        .into();
    }
    match &l.failed {
        Some(why) => tr!(
            "parts of an unfinished upload may still use space on the server; they couldn't be removed: {why}",
            why = why
        ),
        None if l.by_itself => tr!(
            "parts of an unfinished upload take paid space on the server; MyXterm removes them in a while if this tab stays connected"
        )
        .into(),
        None => tr!(
            "parts of an unfinished upload take paid space on the server until they are removed"
        )
        .into(),
    }
}

impl CommanderView {
    /// How many ended transfers the queue shows: at a height of the user's, where it scrolls, as many as the Files
    /// panel. The rows are all drawn, so there is an end to them.
    pub(super) fn history_rows(&self, cx: &gpui::App) -> usize {
        if self.pane.sized(cx) {
            HISTORY_SHOWN
        } else {
            HISTORY_ROWS
        }
    }

    /// The rows with an action, from the top.
    pub(super) fn queue_rows(&self, cx: &gpui::App) -> Vec<QueueRow> {
        let fc = self.queue_fc().read(cx);
        let ready = fc.takes_transfers();
        let server = fc.server();
        let renames = (fc.renames().iter().filter(|r| !r.stopping)).map(|r| r.generation);
        let left = fc.login().into_iter().flat_map(|l| l.leftovers().all());
        let left = left.filter(|l| ready && !l.removing && l.server == server);
        let done = fc.transfers.history.iter().take(self.history_rows(cx));
        let done = done.filter(|f| {
            let show = matches!(f.outcome, Outcome::Unknown { .. } | Outcome::Rename(..));
            ready && (show || f.can_retry())
        });
        renames
            .map(QueueRow::Rename)
            .chain(left.map(|l| QueueRow::Leftover(l.upload.upload_id.clone())))
            .chain(fc.transfers.active.iter().map(|t| QueueRow::Active(t.id)))
            .chain(done.map(|f| QueueRow::Done(f.id)))
            .collect()
    }

    /// Shift+Tab in a list. `false`: there is nothing to do there.
    pub(super) fn enter_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(first) = self.queue_rows(cx).into_iter().next() else {
            return false;
        };
        // Folded away it is shown first.
        crate::transfers_pane::unfold(self, cx);
        self.queue_keys.select(Some(first));
        window.focus(&self.queue_keys.focus, cx);
        cx.notify();
        true
    }

    /// Before every draw. When the last row with an action went away under the keyboard, the active list has it again.
    pub(super) fn sync_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.queue_keys.focus.is_focused(window);
        if !here && self.queue_keys.at.is_none() && self.queue_keys.armed.is_none() {
            return;
        }
        let rows = self.queue_rows(cx);
        let k = &mut self.queue_keys;
        if !here || k.at.as_ref().is_some_and(|r| !rows.contains(r)) {
            k.at = None;
        }
        if (k.armed.as_ref()).is_some_and(|id| !rows.contains(&QueueRow::Leftover(id.clone()))) {
            k.armed = None;
        }
        if here && rows.is_empty() {
            let h = self.side_focus(self.active, cx);
            window.focus(&h, cx);
        }
    }

    pub(super) fn queue_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A link in it that was clicked has its own keys.
        if !self.queue_keys.focus.is_focused(window) {
            return;
        }
        let rows = self.queue_rows(cx);
        let at = (self.queue_keys.at.as_ref()).and_then(|r| rows.iter().position(|o| o == r));
        match combo(&ev.keystroke).as_str() {
            "down" => {
                let to = at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)));
                self.queue_keys.select(rows.get(to).cloned());
            }
            "up" => {
                let to = at.unwrap_or(rows.len()).saturating_sub(1);
                self.queue_keys.select(rows.get(to).cloned());
            }
            // XFER-001: with Shift the waiting transfer goes there, and the keyboard with it.
            k @ ("shift-up" | "shift-down" | "shift-home" | "shift-end") => {
                if let Some(QueueRow::Active(id)) = at.and_then(|i| rows.get(i)) {
                    let to = match k {
                        "shift-up" => Step::Up,
                        "shift-down" => Step::Down,
                        "shift-home" => Step::Next,
                        _ => Step::End,
                    };
                    let id = *id;
                    self.queue_fc()
                        .clone()
                        .update(cx, |c, cx| c.move_waiting(id, to, cx));
                    self.queue_keys.follows.set(at);
                }
            }
            "home" => self.queue_keys.select(rows.first().cloned()),
            "end" => self.queue_keys.select(rows.last().cloned()),
            // A key held down is one press.
            "enter" if !ev.is_held => {
                if let Some(row) = at.and_then(|i| rows.get(i)) {
                    self.queue_do(&row.clone(), cx);
                    if matches!(row, QueueRow::Done(_)) {
                        // Shown or started again: both are in the list.
                        self.set_active(Side::Remote, window, cx);
                    }
                }
            }
            "enter" => {}
            "escape" => match self.queue_keys.at.clone() {
                Some(r @ QueueRow::Rename(_)) => self.queue_do(&r, cx),
                _ if self.queue_keys.armed.take().is_some() => {}
                _ => self.set_active(self.active, window, cx),
            },
            "tab" | "shift-tab" => self.set_active(self.active, window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// What the link of `row` does, by mouse or keyboard.
    pub(super) fn queue_do(&mut self, row: &QueueRow, cx: &mut Context<Self>) {
        match row {
            QueueRow::Rename(g) => self.fc.update(cx, |c, cx| c.stop_rename(*g, cx)),
            QueueRow::Leftover(id) => {
                if self.queue_keys.armed.as_ref() == Some(id) {
                    self.queue_keys.armed = None;
                    self.fc.update(cx, |c, cx| c.remove_unfinished(id, cx));
                } else {
                    self.queue_keys.armed = Some(id.clone());
                }
            }
            QueueRow::Active(id) => self.queue_fc().clone().update(cx, |c, _| c.cancel(*id)),
            QueueRow::Done(id) => {
                let shown = self.queue_fc().clone();
                let fc = shown.read(cx);
                let Some(f) = fc.transfers.history.iter().find(|f| f.id == *id) else {
                    return;
                };
                match &f.outcome {
                    Outcome::Unknown { target, .. } => self.look_at(&target.clone(), cx),
                    Outcome::Rename(r, _) => {
                        let old = format!("{}/{}", r.dir.trim_end_matches('/'), r.name);
                        self.look_at(&old, cx);
                    }
                    _ => shown.update(cx, |c, cx| c.retry(&[*id], cx)),
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_files::UnfinishedUpload;

    /// "Removes them" is said only of what the open connection watches.
    #[test]
    fn a_leftovers_row_promises_nothing_that_nobody_does() {
        let row = |by_itself, failed: Option<&str>, removing| Leftover {
            upload: UnfinishedUpload {
                path: "/b/f".into(),
                upload_id: "1".into(),
            },
            server: "nas:9000".into(),
            failed: failed.map(str::to_string),
            removing,
            by_itself,
        };
        let promises = |l: &Leftover, connected| {
            leftover_text(l, connected, false).contains("MyXterm removes")
        };
        for by_itself in [true, false] {
            for failed in [None, Some("no")] {
                for removing in [true, false] {
                    let l = row(by_itself, failed, removing);
                    assert!(!promises(&l, false));
                    assert!(leftover_text(&l, false, true).contains("connect to it"));
                    assert_eq!(
                        promises(&l, true),
                        by_itself && failed.is_none() && !removing
                    );
                }
            }
        }
        assert!(leftover_text(&row(true, None, false), true, true).contains("won't appear"));
    }
}
