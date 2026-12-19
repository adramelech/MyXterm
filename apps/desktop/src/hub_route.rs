//! Issue #342, Fable M1: the hub never lets GPUI pick a window for it.
//!
//! `subscribe_in`, `observe_in`, `defer_in` and `on_release_in` run their callback in the entity's *current* window,
//! the last window that drew it. Once a second window draws the workspace, that window becomes the hub's current
//! window, and when it closes the hub has none until another window draws. While the main window is hidden or
//! minimized nothing draws it, and GPUI drops those callbacks without a trace (`App::with_window` returns `None`). A
//! pane's `Exited`, a multi-input keystroke, a sign-in card's answer would all be lost.
//!
//! So the hub subscribes through [`Workspace::hub_subscribe`] and defers through [`Workspace::in_main`]. Both run
//! the callback in the main window, by its handle, whichever window drew last. A source test keeps the window-bound
//! APIs out of every `impl Workspace` block.

use super::*;
use gpui::{AnyWindowHandle, EventEmitter};

impl Workspace {
    /// The main window, the one this workspace was made in (it lives as long as the workspace).
    pub(super) fn main_window(window: &Window) -> AnyWindowHandle {
        window.window_handle()
    }

    /// `cx.subscribe_in(emitter, window, f)`, routed to the main window instead of the hub's current window.
    ///
    /// The event is handled when GPUI flushes effects, when no window is being updated, so the main window can be
    /// updated then and there. Nothing is deferred and the order of events is kept. Only a closed main window (the
    /// app is quitting) drops an event.
    pub(super) fn hub_subscribe<E, Ev>(
        &self,
        emitter: &Entity<E>,
        cx: &mut Context<Self>,
        mut f: impl FnMut(&mut Workspace, &Entity<E>, &Ev, &mut Window, &mut Context<Workspace>)
        + 'static,
    ) -> Subscription
    where
        E: EventEmitter<Ev> + 'static,
        Ev: 'static,
    {
        let ws = cx.weak_entity();
        let main = self.main;
        App::subscribe(cx, emitter, move |emitter, ev, cx| {
            let _ = main.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| f(ws, &emitter, ev, window, cx))
            });
        })
    }

    /// `cx.defer_in(window, f)`, routed to the main window: runs `f` after the current effects, in the main window.
    pub(super) fn in_main(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        let ws = cx.weak_entity();
        let main = self.main;
        App::defer(cx, move |cx| {
            let _ = main.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| f(ws, window, cx))
            });
        });
    }

    /// Change hooks that used to run in `render` (Fable M1 / F7, design R4): nothing the hub must do waits for the
    /// main window to draw a frame, and drawing never changes the hub. Runs after every change of the workspace.
    pub(super) fn after_change(&mut self, cx: &mut Context<Self>) {
        self.sync_output_watch(cx);
        if let Some(text) = self.info.take() {
            self.push_toast(text, cx);
        }
        // The bulk-connect queue is driven by pane events and has no ticking timer (BUG-076). A place freed any
        // other way, with tabs still waiting and nothing armed, is picked up right after this change.
        if self.queue_stalled() {
            self.in_main(cx, |ws, window, cx| {
                if ws.queue_stalled() {
                    ws.queue_run(window, cx)
                }
            });
        }
        // Whatever changed the sessions or the labels, nothing is drawn with a pane guarding by an older state.
        self.sync_safety(cx);
    }
}

#[cfg(test)]
mod tests {
    /// Fable M1 / design R5: no `impl Workspace` block, in any file, uses an API that runs in the hub's current
    /// window. The match is on the text of the enclosing top-level `impl` line.
    #[test]
    fn the_hub_never_runs_in_whichever_window_drew_last() {
        const BANNED: [&str; 4] = [
            "subscribe_in(",
            "observe_in(",
            "defer_in(",
            "on_release_in(",
        ];
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut files = vec![];
        let mut stack = vec![std::path::PathBuf::from(dir)];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).expect("src dir") {
                let p = e.expect("entry").path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        assert!(files.len() > 50, "found the sources");
        let mut bad = vec![];
        for f in &files {
            let src = std::fs::read_to_string(f).expect("read");
            let code = src.split("#[cfg(test)]").next().unwrap_or(&src);
            let mut owner = "";
            for (n, line) in code.lines().enumerate() {
                if line.starts_with("impl") {
                    owner = line;
                }
                let hub = owner.contains(" Workspace {") || owner.contains(" Workspace{");
                if hub
                    && BANNED.iter().any(|b| line.contains(b))
                    && !line.trim_start().starts_with("//")
                {
                    bad.push(format!("{}:{}: {}", f.display(), n + 1, line.trim()));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "window-bound calls in the hub:\n{}",
            bad.join("\n")
        );
    }

    /// Design R4: the hub's render path doesn't turn `info` into a toast, look at the queue or sync PROD state;
    /// those run after every change (`after_change`), not only when the main window draws.
    #[test]
    fn drawing_the_hub_changes_nothing_that_must_happen() {
        let ws = include_str!("workspace.rs");
        let at = ws.find("impl Render for Workspace").expect("render");
        let end = at
            + ws[at..]
                .find("let content: Option<gpui::AnyElement>")
                .expect("render body");
        let head = &ws[at..end];
        for gone in [
            "push_toast",
            "queue_run",
            "queue_stalled",
            "sync_safety",
            "sync_output_watch",
        ] {
            assert!(!head.contains(gone), "render still does {gone}");
        }
        assert!(ws.contains("cx.observe_self(|ws, cx| ws.after_change(cx))"));
    }
}
