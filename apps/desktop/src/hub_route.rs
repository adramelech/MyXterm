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

    /// `cx.subscribe_in(emitter, window, f)`, routed to the main window (or, for a pane, the window showing it,
    /// issue #342 step 2b) instead of the hub's current window.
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
            // Issue #342: a pane's event is handled in the window that shows the pane (a detached window's pane
            // closes, splits and focuses there); everything else in the main window.
            let id = emitter.entity_id();
            let target = ws.upgrade().map_or(main, |w| w.read(cx).window_for(id));
            let ran = target.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| f(ws, &emitter, ev, window, cx))
            });
            if ran.is_err() && target != main {
                let _ = main.update(cx, |_, window, cx| {
                    ws.update(cx, |ws, cx| f(ws, &emitter, ev, window, cx))
                });
            }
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
            self.push_hint(text, cx);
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
        // Issue #342: detached windows without tabs close; their titles follow their active tabs.
        self.sync_windows(cx);
        self.raise_main_for_sheet(cx);
        self.backups_after_change(cx);
        self.removed_after_change(cx);
        self.sync_after_change(cx);
        self.teams_after_change(cx);
        self.reach_after_change();
    }
}

#[cfg(test)]
mod tests {
    /// The lines of `src` that are built outside tests, numbered from 1: everything before its test module, less
    /// each item marked `#[cfg(test)]` (a field, a statement, a function or a module, up to where it ends).
    fn production_lines(src: &str) -> Vec<(usize, &str)> {
        let code = src
            .find("\n#[cfg(test)]\nmod ")
            .map_or(src, |at| &src[..at]);
        let mut out = Vec::new();
        let mut skip: Option<i32> = None;
        let mut marked = false;
        for (n, line) in code.lines().enumerate() {
            let l = line.trim();
            if let Some(depth) = skip.as_mut() {
                *depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
                if *depth <= 0 && (l.ends_with('}') || l.ends_with("};") || l.ends_with(';')) {
                    skip = None;
                }
                continue;
            }
            if l == "#[cfg(test)]" {
                marked = true;
                continue;
            }
            if marked {
                marked = false;
                let depth = line.matches('{').count() as i32 - line.matches('}').count() as i32;
                if depth > 0 || !(l.ends_with(';') || l.ends_with(',') || l.ends_with('}')) {
                    skip = Some(depth);
                }
                continue;
            }
            out.push((n + 1, line));
        }
        out
    }

    /// Fable M1 / design R5, and M-5 of the code review: no `impl Workspace` block, in any file, uses an API that
    /// runs in the hub's current window, or ties a task to the window it was started in (a detached window that
    /// closes would drop it: the task uses `cx.spawn` and picks its window when it is done, `in_strip` / `in_main`).
    /// The match is on the text of the enclosing top-level `impl` line.
    #[test]
    fn the_hub_never_runs_in_whichever_window_drew_last() {
        const BANNED: [&str; 6] = [
            "subscribe_in(",
            "observe_in(",
            "defer_in(",
            "on_release_in(",
            "spawn_in(window",
            "update_in(",
        ];
        // `file:needle` pairs allowed with a reason; none today.
        const ALLOWED: [(&str, &str); 0] = [];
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
        let mut seen_workspace = 0;
        for f in &files {
            let src = std::fs::read_to_string(f).expect("read");
            let name = f.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let mut owner = "";
            for (n, line) in production_lines(&src) {
                if line.starts_with("impl") {
                    owner = line;
                }
                let hub = owner.contains(" Workspace {") || owner.contains(" Workspace{");
                if name == "workspace.rs" && hub {
                    seen_workspace = seen_workspace.max(n);
                }
                if hub && !line.trim_start().starts_with("//") {
                    for b in BANNED {
                        if line.contains(b) && !ALLOWED.contains(&(name, b)) {
                            bad.push(format!("{}:{}: {}", f.display(), n, line.trim()));
                        }
                    }
                }
            }
        }
        // The scan reads past the first `#[cfg(test)]` (it used to stop there, at line 79 of workspace.rs).
        assert!(seen_workspace > 5000, "workspace.rs was scanned");
        assert!(
            bad.is_empty(),
            "window-bound calls in the hub:\n{}",
            bad.join("\n")
        );
    }

    #[test]
    fn the_scan_skips_only_test_items() {
        let src = "impl Workspace {\n    #[cfg(test)]\n    fn t(&self) {\n        x.update_in(cx);\n    }\n    fn p(&self) {\n        #[cfg(test)]\n        hook();\n        live();\n    }\n}\n#[cfg(test)]\nmod tests {\n    fn u() {}\n}\n";
        let lines: Vec<&str> = production_lines(src)
            .into_iter()
            .map(|(_, l)| l.trim())
            .collect();
        assert!(lines.contains(&"live();"));
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("update_in") || l.contains("hook") || l.contains("fn u"))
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
