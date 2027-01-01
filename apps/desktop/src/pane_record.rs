//! Recording this pane (REC-001): what it receives goes into an asciicast file, from the screen as it is now on. The
//! file and its format are in `myxterm-recording`; here is the pane's side. No key pressed here ever reaches it.

use super::*;
use myxterm_sessionlog::{Event, FailureKind, Logger, Names};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A recording that runs. Dropping it ends the file, with everything received so far in it.
pub(super) struct PaneRecording {
    logger: Logger,
    /// The file, once it exists.
    path: Option<PathBuf>,
    _events: Task<()>,
}

/// Where a recording of this pane would go, and what it is called.
#[derive(Clone)]
pub(crate) struct RecordTo {
    pub folder: PathBuf,
    pub names: Names,
}

impl TerminalView {
    #[cfg(test)]
    pub(crate) fn recorded_size_for_test(&self) -> (u16, u16) {
        let s = self.session.size();
        (s.cols, s.rows)
    }

    pub(crate) fn recording(&self) -> bool {
        self.recording.is_some()
    }

    /// The file a running recording writes, once it is open.
    pub(crate) fn recording_file(&self) -> Option<&Path> {
        self.recording.as_ref()?.path.as_deref()
    }

    /// "Record every connection" of the saved session: `Some` starts one with each connection from now on.
    pub(crate) fn record_each(&mut self, to: Option<RecordTo>) {
        self.record_each = to;
    }

    pub(crate) fn start_recording(
        &mut self,
        to: RecordTo,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        // A question stands where the session will be (TEAM-001): what follows the answer is recorded.
        if self.waiting.is_some() {
            self.record_later = Some(to);
            return Ok(());
        }
        if self.identity.is_built_in_mosh() {
            return Err(crate::mosh_tab::no_log().into());
        }
        if !self.session.can_observe_output() {
            return Err(myxterm_l10n::tr!(
                "Can't record this tab: the output of local shells can't be recorded on Windows yet."
            )
            .into());
        }
        let size = self.session.size();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let logger =
            myxterm_recording::record(to.folder, to.names, (size.cols, size.rows), move |e| {
                let _ = tx.unbounded_send(e);
            })
            .map_err(|e| not_started(&e))?;
        self.record_into(&logger).map_err(|e| not_started(&e))?;
        let events = cx.spawn(async move |this, cx| {
            while let Some(e) = rx.next().await {
                if this.update(cx, |v, cx| v.on_record_event(e, cx)).is_err() {
                    break;
                }
            }
        });
        self.recording = Some(PaneRecording {
            logger,
            path: None,
            _events: events,
        });
        cx.notify();
        Ok(())
    }

    /// Ends the recording; `Some` if one ran, with its file once that existed.
    pub(crate) fn stop_recording(&mut self, cx: &mut Context<Self>) -> Option<Option<PathBuf>> {
        self.record_later = None;
        let r = self.recording.take()?;
        let _ = self.session.set_recorder(None);
        cx.notify();
        Some(r.path)
    }

    /// After a reconnect: the same file goes on, from the new session's screen; or a new one begins for a session that
    /// records every connection.
    pub(super) fn recording_goes_on(&mut self, cx: &mut Context<Self>) {
        if self.waiting.is_some() {
            return;
        }
        let new = (self.record_later.take()).or_else(|| self.record_each.clone());
        let failed = match (&self.recording, new) {
            (Some(r), _) => self.record_into(&r.logger).map_err(|e| not_started(&e)),
            (None, Some(to)) => self.start_recording(to, cx),
            (None, None) => return,
        };
        if let Err(e) = failed {
            self.recording = None;
            cx.emit(TerminalEvent::Log(crate::session_log::Tell::Warn(e)));
        }
    }

    pub(super) fn recording_resized(&self) {
        if let Some(r) = &self.recording {
            let size = self.session.size();
            r.logger.set_size(size.cols, size.rows);
        }
    }

    /// Hands what this pane's session receives to `logger`, after its screen as it is when the next output comes: that
    /// is drawn on the session's own thread, so nothing is in the file twice and nothing is missing between the two.
    fn record_into(&self, logger: &Logger) -> std::io::Result<()> {
        let size = self.session.size();
        logger.set_size(size.cols, size.rows);
        let (mut tap, screen, since) = (
            logger.tap(),
            self.session.screen_source(),
            SystemTime::now(),
        );
        let mut begun = false;
        self.session.set_recorder(Some(Box::new(move |b: &[u8]| {
            if !begun {
                begun = true;
                tap.observe_at(&screen.draw(), since);
            }
            tap.observe(b);
        })))
    }

    fn on_record_event(&mut self, e: Event, cx: &mut Context<Self>) {
        let say = match e {
            Event::Opened { path } | Event::Rotated { path } | Event::Resumed { path, .. } => {
                if let Some(r) = &mut self.recording {
                    r.path = Some(path);
                }
                None
            }
            // What is missing can't be put back in its place, so there is no going on: the file has what came before.
            Event::Failed(f) => Some(failure(f.kind, &f.detail)),
            Event::Full { path, bytes } => Some(myxterm_l10n::tr!(
                "The recording ended: it reached its largest size, {size}. The file {file} has everything up to now.",
                size = crate::file_list::human_size(bytes),
                file = path.display()
            )),
            Event::Stopped { .. } | Event::Note(_) => None,
        };
        if let Some(text) = say
            && self.stop_recording(cx).is_some()
        {
            cx.emit(TerminalEvent::Log(crate::session_log::Tell::Warn(text)));
        }
        cx.notify();
    }
}

fn not_started(e: &dyn std::fmt::Display) -> String {
    myxterm_l10n::tr!("The recording can't start: {e}", e = e)
}

fn failure(kind: FailureKind, detail: &str) -> String {
    let why = match kind {
        FailureKind::DiskFull => myxterm_l10n::tr!("the disk is full"),
        FailureKind::PermissionDenied => {
            myxterm_l10n::tr!("there is no permission to write the file")
        }
        FailureKind::Removed => myxterm_l10n::tr!("the file or its folder was removed"),
        FailureKind::Overflow => myxterm_l10n::tr!("the disk didn't keep up with the output"),
        FailureKind::UnsafePath | FailureKind::Other => detail,
    };
    myxterm_l10n::tr!(
        "The recording stopped: {why}. What was recorded before is kept.",
        why = why
    )
}
