//! Session recordings in the workspace (REC-001): Start or stop recording for the focused pane, "Record every
//! connection" of a saved session, the Recordings tab and the tabs that play one.

use super::*;
use crate::recordings_view::RecordingsEvent;
use crate::terminal_view::RecordTo;
use std::path::{Path, PathBuf};

/// The folder for recordings, if this run may write there: demo mode never records.
fn folder() -> Result<PathBuf, String> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return Err(tr!("Demo mode never records.").into());
    }
    myxterm_paths::layout().ensure_writable()?;
    myxterm_paths::recordings_dir()
        .ok_or_else(|| tr!("There is no folder for recordings on this computer.").into())
}

impl Workspace {
    fn record_to(
        &self,
        view: &Entity<TerminalView>,
        session: Option<&str>,
        cx: &App,
    ) -> Result<RecordTo, String> {
        let entry = session.and_then(|id| self.entry_by_id(id));
        let v = view.read(cx);
        Ok(RecordTo {
            folder: folder()?,
            names: crate::session_log::names_for(v.identity(), entry, v.title()),
        })
    }

    /// "Start or stop recording", for the focused pane of the active tab.
    pub(super) fn toggle_recording(&mut self, s: usize, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            self.banner = Some(tr!("Open a terminal tab first, then record it.").to_owned());
            cx.notify();
            return;
        };
        let (view, session) = (t.pane().view.clone(), t.pane().session.clone());
        if let Some(file) = view.update(cx, |v, cx| v.stop_recording(cx)) {
            self.info = Some(match file {
                Some(f) => tr!(
                    "Recorded into {file}. The command box has Recordings, to play it.",
                    file = f.file_name().unwrap_or_default().to_string_lossy()
                ),
                None => tr!("Recording stopped.").to_owned(),
            });
            self.recordings_changed(cx);
            cx.notify();
            return;
        }
        let started = self
            .record_to(&view, session.as_deref(), cx)
            .and_then(|to| view.update(cx, |v, cx| v.start_recording(to, cx)));
        match started {
            Ok(()) => {
                self.info = Some(
                    tr!("Recording. Everything programs show in this tab goes into a file, also a password they show.")
                        .to_owned(),
                );
            }
            Err(e) => self.banner = Some(e),
        }
        cx.notify();
    }

    /// A new pane of a session with "Record every connection" records from its first output on.
    pub(super) fn record_if_wanted(
        &mut self,
        view: &Entity<TerminalView>,
        session: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.record_each(view, session, cx);
        let wanted = session
            .and_then(|id| self.entry_by_id(id))
            .is_some_and(|e| e.log.record);
        if !wanted || self.demo {
            return;
        }
        let started = self
            .record_to(view, session, cx)
            .and_then(|to| view.update(cx, |v, cx| v.start_recording(to, cx)));
        if let Err(e) = started {
            self.banner = Some(e);
            cx.notify();
        }
    }

    /// Tells the pane what its saved session says about the connections to come.
    pub(super) fn record_each(
        &self,
        view: &Entity<TerminalView>,
        session: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let wanted = session
            .and_then(|id| self.entry_by_id(id))
            .is_some_and(|e| e.log.record);
        let to = (wanted && !self.demo)
            .then(|| self.record_to(view, session, cx).ok())
            .flatten();
        view.update(cx, |v, _| v.record_each(to));
    }

    pub(super) fn open_recordings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let open = (self.tabs.iter()).position(|t| matches!(t, Tab::Recordings(_)));
        let i = match open {
            Some(i) => {
                self.recordings_changed(cx);
                i
            }
            None => {
                let folder = myxterm_paths::recordings_dir();
                let view = cx.new(|cx| RecordingsView::new(folder, cx));
                let sub = self.hub_subscribe(
                    &view,
                    cx,
                    |ws, _, ev: &RecordingsEvent, window, cx| match ev {
                        RecordingsEvent::Play(path) => ws.play_recording(path.clone(), window, cx),
                        RecordingsEvent::Delete(path, name) => {
                            ws.ask_delete_recording(path.clone(), name, window, cx)
                        }
                    },
                );
                self._subs.push(sub);
                self.push_tab(MAIN_STRIP, Tab::Recordings(view))
            }
        };
        self.activate(i, window, cx);
    }

    /// Plays `path` in a tab of its own; one that plays it already comes to the front.
    pub(super) fn play_recording(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = (self.tabs.iter())
            .position(|t| matches!(t, Tab::Replay(v) if v.read(cx).path() == path));
        let i = open.unwrap_or_else(|| {
            let view = cx.new(|cx| ReplayView::new(path, cx));
            self.push_tab(MAIN_STRIP, Tab::Replay(view))
        });
        self.activate(i, window, cx);
    }

    /// The same from `at` on (SRCH-001).
    pub(super) fn play_recording_at(
        &mut self,
        path: PathBuf,
        at: std::time::Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.play_recording(path.clone(), window, cx);
        for t in &self.tabs {
            if let Tab::Replay(v) = t
                && v.read(cx).path() == path
            {
                v.update(cx, |v, cx| v.seek(at, cx));
            }
        }
    }

    /// The Recordings tab, if there is one, reads its folder again.
    fn recordings_changed(&self, cx: &mut Context<Self>) {
        for t in &self.tabs {
            if let Tab::Recordings(v) = t {
                v.update(cx, |v, cx| v.reload(cx));
            }
        }
    }

    fn recorded_now(&self, path: &Path, cx: &App) -> bool {
        self.tabs.iter().any(|t| match t {
            Tab::Terminal(t) => {
                (t.panes.iter()).any(|p| p.view.read(cx).recording_file() == Some(path))
            }
            _ => false,
        })
    }

    fn ask_delete_recording(
        &mut self,
        path: PathBuf,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recorded_now(&path, cx) {
            self.banner =
                Some(tr!("This recording is still being written. Stop it first.").to_owned());
            cx.notify();
            return;
        }
        self.ask_modal(
            || sidebar_tree::Confirm {
                title: tr!(safety, "Delete this recording?").into(),
                lines: vec![
                    name.to_owned(),
                    tr!(safety, "The file is deleted from this computer for good.").into(),
                ],
                prod: 0,
                button: tr!(button, "Delete recording").into(),
                alt: None,
                action: sidebar_tree::ConfirmAction::DeleteRecording(path.clone()),
                at: sidebar_tree::Stop::Cancel,
            },
            window,
            cx,
        );
    }

    pub(super) fn delete_recording(&mut self, path: &Path, cx: &mut Context<Self>) {
        let deleted = folder().and_then(|f| {
            myxterm_recording::shelf::delete(path, &f)
                .map_err(|e| tr!("The recording wasn't deleted: {e}.", e = e))
        });
        if let Err(e) = deleted {
            self.banner = Some(e);
        }
        self.recordings_changed(cx);
        cx.notify();
    }
}

#[cfg(test)]
#[path = "recordings_tests.rs"]
mod tests;
