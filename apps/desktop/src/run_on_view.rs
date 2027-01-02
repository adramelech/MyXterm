//! Run on N hosts tab (AUTO-002, S5: a tool tab, never a modal, so terminals stay usable and a hung host can't block
//! the app). The rules live in `myxterm-runon`; this view maps clicks and keys to its calls and draws the state.
//!
//! Keyboard (B4): no run button is focused by default (the command field is); Enter and Space on a focused run button
//! do nothing; the run chord (⌘↩ / Ctrl+Enter) goes through [`ChordGuard`], which never trusts the platform's
//! auto-repeat flag (C1); Esc never cancels a run. A finished stage never moves focus.
//!
//! Per-frame work is bounded (C5): first lines and groups are computed when results arrive, both lists are
//! virtualised (`uniform_list`), and an opened row shows a capped head and tail of its output.

use crate::assets::icon;
use crate::run_on::{self, AuthEnv};
use crate::select_text::{SelectText, list_text, page_text};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace, env_plate, focusable_flat, keycap, plate};
use futures::StreamExt;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    KeyUpEvent, Subscription, Task, Window, div, prelude::*, px, uniform_list,
};
use myxterm_l10n::{tr, trn};
use myxterm_runon::results::{self, Group, GroupKind};
use myxterm_runon::{
    Activation, AuditLog, AuditWriter, Blocker, ChordGuard, Env, ExecSettings, Flow, Knowledge,
    RunEvent, RunPlan, StageHandle, StageKind, Step,
};
use myxterm_sessions::{Entry, Kind};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Saved and imported sessions, read fresh at every advance (the plan is compared against them, B1).
pub type SessionSource = Rc<dyn Fn(&App) -> Vec<Entry>>;
/// The session-log folder (where the audit record goes).
pub type LogRoot = Rc<dyn Fn(&App) -> Result<PathBuf, String>>;

/// The page's texts that can be selected: its head, the chosen hosts, what is under them, the preview, the results, the
/// opened row and the messages above the buttons.
const PAGE: &str = "run-on";
const HOSTS: &str = "run-on-hosts";
const COMMAND: &str = "run-on-command";
const PREVIEW: &str = "run-on-preview";
const RESULTS: &str = "run-on-results";
const DETAIL: &str = "run-on-detail";
const NOTES: &str = "run-on-notes";

/// Rows of the host picker shown at most (refine the filter for more).
const PICKER_ROWS: usize = 60;
/// Fixed row heights of the virtualised lists.
const PREVIEW_ROW_H: f32 = 34.0;
const RESULT_ROW_H: f32 = 26.0;
/// Visible height of a list before it scrolls.
const LIST_MAX_H: f32 = 440.0;
/// An opened row shows at most this much of each stream's head and of its tail (C5).
const DETAIL_CAP: usize = 16 * 1024;

fn activation(ev: &ClickEvent) -> Activation {
    match ev {
        ClickEvent::Keyboard(k) if k.button == gpui::KeyboardButton::Space => Activation::Space,
        e if e.is_keyboard() => Activation::Enter,
        _ => Activation::Pointer,
    }
}

/// One row of the virtualised results list.
#[derive(Clone, Copy)]
enum Item {
    Header(usize),
    Row(usize),
}

pub struct RunOnView {
    /// The page's scroll position and scrollbar (BUG-110).
    pub(crate) scroll: crate::page_scroll::PageScroll,
    flow: Flow,
    selected: Vec<String>,
    sessions: SessionSource,
    log_root: LogRoot,
    command: Entity<TextInput>,
    filter: Entity<TextInput>,
    concurrency: Entity<TextInput>,
    timeout: Entity<TextInput>,
    typed: Entity<TextInput>,
    known_hosts: Vec<PathBuf>,
    secrets: Arc<run_on::RunSecrets>,
    audit: Option<AuditWriter>,
    audit_error: Option<String>,
    error: Option<String>,
    info: Option<String>,
    stage: Option<StageHandle>,
    chord: ChordGuard,
    /// The row whose output is shown below the list.
    open_row: Option<usize>,
    /// First line per target, computed when its result arrives (C5).
    first_lines: Vec<String>,
    /// Groups and the flattened list, computed once after a stage ends (never per frame).
    groups: Option<Rc<(Vec<Group>, Vec<Item>)>>,
    _events: Option<Task<()>>,
    _dwell: Option<Task<()>>,
    /// Reading the selected sessions' credential records off the UI thread before a preview (BUG-019).
    _read: Option<Task<()>>,
    _typed_sub: Option<Subscription>,
    focus: FocusHandle,
}

impl Focusable for RunOnView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        // The command field, never a run button (B4 b).
        self.command.focus_handle(cx)
    }
}

impl RunOnView {
    pub fn new(
        selected: Vec<String>,
        sessions: SessionSource,
        log_root: LogRoot,
        cx: &mut Context<Self>,
    ) -> RunOnView {
        let field = |placeholder: &str, value: &str, max: usize, cx: &mut Context<Self>| {
            let (p, v) = (placeholder.to_string(), value.to_string());
            cx.new(move |cx| {
                TextInput::new(&p, &v, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(max)
            })
        };
        let typed = field(tr!("PROD count"), "", 6, cx);
        // C3: the typed PROD count drives the Preview on every keystroke (inclusion, order, label).
        let sub = cx.subscribe(&typed, |this: &mut Self, t, _: &InputEvent, cx| {
            let text = t.read(cx).text();
            this.flow.set_typed_count(&text);
            this.arm_dwell(cx);
            cx.notify();
        });
        RunOnView {
            scroll: crate::page_scroll::PageScroll::new(),
            flow: Flow::new(),
            selected,
            sessions,
            log_root,
            command: field(
                tr!("command, e.g. uptime"),
                "",
                myxterm_runon::command::MAX_COMMAND_BYTES,
                cx,
            ),
            filter: cx.new(|cx| {
                TextInput::new(tr!("Filter SSH sessions to add"), "", cx)
                    .first_line_paste()
                    .max_len(128)
            }),
            concurrency: field("5", "5", 2, cx),
            timeout: field("60", "60", 4, cx),
            typed,
            known_hosts: Vec::new(),
            secrets: Arc::default(),
            audit: None,
            audit_error: None,
            error: None,
            info: None,
            stage: None,
            chord: ChordGuard::default(),
            open_row: None,
            first_lines: Vec::new(),
            groups: None,
            _events: None,
            _dwell: None,
            _read: None,
            _typed_sub: Some(sub),
            focus: cx.focus_handle(),
        }
    }

    /// Replaces the selection with the sidebar's (S7: the menu said "N hosts"). Only while composing; runs nothing.
    pub fn set_selection(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if !matches!(self.flow.step(), Step::Compose | Step::Done(_)) || ids.is_empty() {
            return;
        }
        if ids != self.selected {
            self.info = Some(trn!(
                n = ids.len(),
                one = "Selection replaced: {n} host from the sidebar.",
                other = "Selection replaced: {n} hosts from the sidebar."
            ));
        }
        self.selected = ids;
        cx.notify();
    }

    /// Fills in the command (a snippet's). Only while composing; runs nothing. `false`: not now.
    pub fn set_command(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let ok = matches!(self.flow.step(), Step::Compose | Step::Done(_));
        if ok {
            self.command.update(cx, |f, cx| f.set_text(text, cx));
        }
        ok
    }

    pub fn is_running(&self) -> bool {
        self.flow.is_running()
    }

    /// One timer to redraw when a dwell ends (no polling).
    fn arm_dwell(&mut self, cx: &mut Context<Self>) {
        self._dwell = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(myxterm_runon::flow::DWELL + Duration::from_millis(20))
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    fn stale(&self, cx: &App) -> usize {
        let Some(plan) = self.flow.plan() else {
            return 0;
        };
        let (fresh, _) = run_on::resolve_all(
            &plan.session_ids(),
            &(self.sessions)(cx),
            &AuthEnv::detect(),
        );
        plan.changed_since(&fresh)
    }

    fn options(&self, cx: &App) -> Result<myxterm_runon::Options, String> {
        let num = |e: &Entity<TextInput>| e.read(cx).text().trim().parse::<u64>();
        let conc = num(&self.concurrency)
            .ok()
            .filter(|n| (1..=myxterm_runon::flow::MAX_CONCURRENCY as u64).contains(n))
            .ok_or(tr!("Hosts at a time: 1 to 20."))?;
        let secs = num(&self.timeout)
            .ok()
            .filter(|n| (1..=3600).contains(n))
            .ok_or(tr!("Time limit per host: 1 to 3600 seconds."))?;
        let mut o = self.flow.options;
        o.concurrency = conc as usize;
        o.timeout = Duration::from_secs(secs);
        Ok(o.bounded())
    }

    fn reset_results(&mut self) {
        let n = self.flow.plan().map_or(0, |p| p.targets.len());
        self.first_lines = vec![String::new(); n];
        self.groups = None;
        self.open_row = None;
    }

    // ---- advances -------------------------------------------------------------------------------------------------

    fn advance(&mut self, how: Activation, override_failure: bool, cx: &mut Context<Self>) {
        self.error = None;
        match self.flow.step().clone() {
            Step::Compose | Step::Done(_) => self.preview(how, cx),
            Step::Preview => self.start(how, cx),
            Step::Review { .. } => self.continue_run(how, override_failure, cx),
            Step::Running { .. } => {}
        }
        cx.notify();
    }

    fn preview(&mut self, how: Activation, cx: &mut Context<Self>) {
        if !how.is_deliberate() {
            return;
        }
        let cmd = self.command.read(cx).text();
        if let Some(why) = myxterm_runon::check_command(&cmd).refused {
            self.error = Some(why.into());
            return;
        }
        if self.selected.is_empty() {
            self.error = Some(tr!("Add at least one SSH session.").into());
            return;
        }
        let options = match self.options(cx) {
            Ok(o) => o,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        // The credentials' keychain records (login names) are read off the UI thread first (BUG-019); the preview
        // is built when they are in.
        let sessions = (self.sessions)(cx);
        let selected = sessions.iter().filter(|e| self.selected.contains(&e.id));
        let unread = crate::vault_io::uncached_of(&crate::place::signs_all(selected), &[]);
        if !unread.is_empty() {
            if self._read.is_some() {
                return;
            }
            self.error = Some(tr!(
                "Reading the sessions' credentials from the {store}\u{2026}",
                store = crate::credentials_view::store_name()
            ));
            let rx =
                crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&unread));
            self._read = Some(cx.spawn(async move |this, cx| {
                let timer = cx
                    .background_executor()
                    .timer(crate::vault_io::STORE_TIMEOUT);
                let result = match crate::vault_io::first_or_late(rx, timer).await {
                    crate::vault_io::Waited::Done(r) => r,
                    crate::vault_io::Waited::Late(rx) => {
                        let _ = this.update(cx, |v, cx| {
                            v.error = Some(crate::vault_io::slow_text(
                                crate::credentials_view::store_name(),
                            ));
                            cx.notify();
                        });
                        rx.await.ok()
                    }
                };
                let _ = this.update(cx, |v, cx| {
                    v._read = None;
                    match result {
                        Some(Ok(())) => {
                            v.error = None;
                            v.preview(how, cx);
                        }
                        Some(Err(e)) => v.error = Some(tr!("Can't preview: {e}", e = e)),
                        None => {
                            v.error = Some(tr!("Can't preview: {e}", e = crate::vault_io::lost()))
                        }
                    }
                    cx.notify();
                });
            }));
            return;
        }
        let (cands, kh) = run_on::resolve_all(&self.selected, &sessions, &AuthEnv::detect());
        if cands.is_empty() {
            self.error = Some(tr!("None of the selected sessions exist any more.").into());
            return;
        }
        self.known_hosts = kh.unwrap_or_default();
        self.secrets = Arc::new(run_on::RunSecrets::of(&self.selected, &sessions));
        let plan = RunPlan::build(run_on::new_run_id(), cmd, cands);
        self.flow.options = options;
        // The audit folder must be usable (and owner-only, S2) before a run with PROD hosts can start (B9).
        let probe = (self.log_root)(cx).and_then(|root| {
            myxterm_runon::audit::ensure_dir(&root).map_err(|e| format!("{}: {e}", root.display()))
        });
        self.audit_error = probe
            .err()
            .map(|e| tr!("The audit record can't be written ({e}).", e = e));
        self.flow.set_audit_ok(self.audit_error.is_none());
        self.audit = None;
        self.typed.update(cx, |t, cx| t.set_text("", cx));
        match self.flow.preview(plan, how) {
            Ok(()) => {
                self.reset_results();
                self.arm_dwell(cx);
            }
            Err(b) => self.error = Some(b.text()),
        }
    }

    fn audit_failed(&mut self, e: impl std::fmt::Display) {
        self.audit_error = Some(tr!("The audit record couldn't be written: {e}.", e = e));
        self.flow.set_audit_ok(false);
    }

    fn start(&mut self, how: Activation, cx: &mut Context<Self>) {
        if !how.is_deliberate() {
            return;
        }
        let now = Instant::now();
        let stale = self.stale(cx);
        if let Some(b) = self.flow.start_blocker(now, stale) {
            if let Blocker::PlanChanged(_) = b {
                let _ = self.flow.start(how, now, stale);
            }
            if !matches!(b, Blocker::Dwell(_)) {
                self.error = Some(b.text());
            }
            return;
        }
        // C6: the engine must be there before anything moves to Running.
        let rt = match myxterm_sshterm::runtime() {
            Ok(rt) => rt,
            Err(e) => {
                self.error = Some(tr!("Couldn't start the SSH engine: {e}", e = e));
                return;
            }
        };
        // B9: the start record is written and synced before anything is sent, then the first stage's record.
        let Some(plan) = self.flow.plan().cloned() else {
            return;
        };
        let stages = self.flow.planned_stages();
        let written = (self.log_root)(cx)
            .map_err(std::io::Error::other)
            .and_then(|root| {
                let mut log = AuditLog::create(&root, &plan)?;
                log.start(
                    &plan,
                    &stages,
                    &self.flow.options,
                    |id| self.flow.included(id),
                    &run_on::origin(),
                )?;
                AuditWriter::spawn(log)
            });
        match written {
            Ok(w) => {
                self.audit_error = None;
                self.flow.set_audit_ok(true);
                if let Some(first) = stages.first()
                    && let Err(e) = w.stage(0, first)
                {
                    self.audit_failed(e);
                }
                self.audit = Some(w);
            }
            Err(e) => self.audit_failed(e),
        }
        match self.flow.start(how, now, stale) {
            Ok(ids) => self.launch(rt, ids, cx),
            Err(b) => self.error = Some(b.text()),
        }
    }

    fn continue_run(&mut self, how: Activation, override_failure: bool, cx: &mut Context<Self>) {
        if !how.is_deliberate() {
            return;
        }
        let now = Instant::now();
        let stale = self.stale(cx);
        if self
            .flow
            .continue_blocker(now, stale, override_failure)
            .is_none()
        {
            let rt = match myxterm_sshterm::runtime() {
                Ok(rt) => rt,
                Err(e) => {
                    self.error = Some(tr!("Couldn't start the SSH engine: {e}", e = e));
                    return;
                }
            };
            // C6: the stage record first; if it fails, a stage with PROD hosts doesn't start (B9).
            if let (Step::Review { stage, .. }, Some(next), Some(w)) = (
                self.flow.step().clone(),
                self.flow.next_stage(),
                &self.audit,
            ) && let Err(e) = w.stage(stage + 1, &next)
            {
                self.audit_failed(e);
            }
            match self.flow.continue_run(how, now, stale, override_failure) {
                Ok(ids) => {
                    self.groups = None;
                    self.launch(rt, ids, cx);
                }
                Err(b) => self.error = Some(b.text()),
            }
            return;
        }
        match self.flow.continue_run(how, now, stale, override_failure) {
            Ok(_) => {}
            Err(b) => {
                if matches!(self.flow.step(), Step::Done(_)) {
                    self.write_end();
                }
                if !matches!(b, Blocker::Dwell(_)) {
                    self.error = Some(b.text());
                }
            }
        }
    }

    fn launch(
        &mut self,
        rt: &'static tokio::runtime::Runtime,
        ids: Vec<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = self.flow.plan() else {
            self.flow.abort_stage("the plan is gone"); // l10n: not-ui recorded in the audit record
            self.write_end();
            return;
        };
        let targets: Vec<_> = ids
            .iter()
            .filter_map(|i| plan.targets.get(*i).cloned())
            .collect();
        let command: Arc<str> = Arc::from(plan.command.as_str());
        let mut settings = ExecSettings::new(self.known_hosts.clone());
        settings.agent = crate::which_agent::usual();
        settings.concurrency = self.flow.options.concurrency;
        settings.exec_timeout = self.flow.options.timeout;
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<RunEvent>();
        self.stage = Some(myxterm_runon::run_stage(
            rt.handle(),
            targets,
            command,
            settings,
            self.secrets.clone(),
            self.flow.tracker(),
            move |e| {
                let _ = tx.unbounded_send(e);
            },
        ));
        self._events = Some(cx.spawn(async move |this, cx| {
            while let Some(e) = rx.next().await {
                if this.update(cx, |v, cx| v.on_event(e, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn on_event(&mut self, e: RunEvent, cx: &mut Context<Self>) {
        match e {
            RunEvent::Host { target, result } => {
                if let (Some(w), Some(t)) = (
                    self.audit.as_ref(),
                    self.flow.plan().and_then(|p| p.targets.get(target)),
                ) {
                    // Queued to the audit thread (S1); a failure is noticed on the next event.
                    w.host(t, &result);
                }
                if let Some(e) = self.audit.as_ref().and_then(|w| w.failure()) {
                    self.audit_failed(e);
                }
                if let Some(slot) = self.first_lines.get_mut(target) {
                    *slot = results::first_line(&result);
                }
                self.flow.update_host(target, *result);
            }
            RunEvent::StageDone { cancelled } => {
                self.stage = None;
                self.flow.stage_done(Instant::now(), cancelled);
                self.groups = None;
                match self.flow.step() {
                    Step::Done(_) => self.write_end(),
                    Step::Review { .. } => self.arm_dwell(cx),
                    _ => {}
                }
            }
        }
        cx.notify();
    }

    fn write_end(&mut self) {
        let (reason, summary) = match (self.flow.step(), self.flow.plan()) {
            (Step::Done(r), Some(p)) => (r.text(), results::summary(p, self.flow.results())),
            _ => return,
        };
        if let Some(w) = self.audit.take()
            && let Err(e) = w.end(&reason, &summary)
        {
            self.audit_error = Some(tr!("The audit end record couldn't be written: {e}.", e = e));
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.flow.step() {
            Step::Running { .. } => {
                if let Some(s) = &self.stage {
                    s.cancel();
                }
            }
            Step::Review { .. } => {
                self.flow.end_here();
                self.groups = None;
                self.write_end();
            }
            _ => {}
        }
        cx.notify();
    }

    fn back_to_compose(&mut self, cx: &mut Context<Self>) {
        if self.flow.edit().is_ok() {
            self.audit = None;
            self.reset_results();
        }
        cx.notify();
    }

    fn export(&mut self, json: bool, cx: &mut Context<Self>) {
        let Some(plan) = self.flow.plan() else { return };
        let body = if json {
            results::to_json(plan, self.flow.results())
        } else {
            results::to_tsv(plan, self.flow.results())
        };
        let name = format!("run-{}.{}", plan.run_id, if json { "json" } else { "tsv" });
        let dir = crate::platform::home_dir().unwrap_or_else(std::env::temp_dir);
        let rx = crate::system_dialog::save_path(&dir, Some(&name), cx);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let msg = match write_private(&path, body.as_bytes()) {
                Ok(()) => Ok(tr!("Saved to {path}", path = path.display())),
                Err(e) => Err(tr!(
                    "Couldn't save {path}: {e}",
                    path = path.display(),
                    e = e
                )),
            };
            let _ = this.update(cx, |v, cx| {
                match msg {
                    Ok(m) => v.info = Some(m),
                    Err(m) => v.error = Some(m),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let chord = if cfg!(target_os = "macos") {
            k.modifiers.platform && !k.modifiers.control
        } else {
            k.modifiers.control && !k.modifiers.platform
        };
        match k.key.as_str() {
            "enter" if chord && !k.modifiers.alt && !k.modifiers.shift => {
                // C1: one advance per deliberate press, whatever the platform says about auto-repeat.
                let fresh = self.chord.key_down(Instant::now(), ev.is_held);
                self.advance(Activation::Chord { repeat: !fresh }, false, cx);
                cx.stop_propagation();
            }
            "tab" if !chord && !k.modifiers.alt => {
                if k.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                cx.stop_propagation();
            }
            // Esc never cancels a run or discards results (B8).
            _ => {}
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        if ev.keystroke.key == "enter" {
            self.chord.key_up();
        }
    }

    // ---- drawing --------------------------------------------------------------------------------------------------

    fn section(title: SelectText) -> gpui::Div {
        div()
            .p_4()
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(title),
            )
    }

    fn caption(text: impl IntoElement) -> gpui::Div {
        div()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_TERTIARY))
            .child(text)
    }

    fn checkbox(
        id: impl Into<gpui::ElementId>,
        on: bool,
        label: impl Into<String>,
    ) -> gpui::Stateful<gpui::Div> {
        focusable_flat(div().id(id))
            .px_1()
            .mx(px(-4.0))
            .min_h(px(24.0))
            .rounded(px(size::R_SM))
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .child(
                div()
                    .size(px(16.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(c(if on {
                        color::ACCENT
                    } else {
                        color::CONTROL_BORDER
                    }))
                    .when(on, |d| {
                        d.bg(c(color::ACCENT))
                            .child(icon("check", 12.0, color::ON_FILL))
                    }),
            )
            .child(label.into())
    }

    fn env_tag(env: &Env) -> gpui::Div {
        match env {
            Env::Prod => env_plate("prod", true),
            Env::Other(t) => env_plate(t, true),
            Env::Unset => plate("ENV NOT SET".into(), color::PROD, false), // l10n: not-ui a PROD-class plate stays English,
        }
    }

    /// A virtualised list with a bounded visible height.
    fn list(
        id: &'static str,
        count: usize,
        row_h: f32,
        rows: impl 'static + Fn(&mut Self, Range<usize>, &mut Context<Self>) -> Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let h = (count as f32 * row_h).min(LIST_MAX_H).max(row_h);
        div()
            .h(px(h))
            .w_full()
            .child(crate::page_scroll::rows(
                id,
                div().size_full(),
                uniform_list(
                    id,
                    count,
                    cx.processor(move |this: &mut Self, range: Range<usize>, _w, cx| {
                        rows(this, range, cx)
                    }),
                )
                .size_full()
                .pr(px(crate::page_scroll::ROOM)),
            ))
            .into_any_element()
    }

    fn compose(&self, cx: &mut Context<Self>) -> AnyElement {
        let sessions = (self.sessions)(cx);
        let by_id: std::collections::HashMap<&str, &Entry> =
            sessions.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut chosen = div().flex().flex_col().gap_1();
        for (n, id) in self.selected.iter().enumerate() {
            if n >= PICKER_ROWS {
                chosen = chosen.child(Self::caption(list_text(
                    HOSTS,
                    n,
                    tr!("and {more} more", more = self.selected.len() - PICKER_ROWS),
                )));
                break;
            }
            let Some(e) = by_id.get(id.as_str()) else {
                continue;
            };
            let rid = id.clone();
            chosen = chosen.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.0))
                    .child(Self::env_tag(&run_on::env_of(e.environment.as_deref())))
                    .child(div().flex_1().min_w_0().truncate().child(list_text(
                        HOSTS,
                        n,
                        e.name.clone(),
                    )))
                    .child(Self::caption(list_text(HOSTS, n, e.label())))
                    .child(
                        ghost(
                            gpui::ElementId::Name(format!("ro-unsel-{rid}").into()),
                            tr!(ctx = "run on row", "Remove"),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected.retain(|s| *s != rid);
                            cx.notify();
                        })),
                    ),
            );
        }
        let q = self.filter.read(cx).text();
        let mut picker = div().flex().flex_col().gap(px(2.0));
        let mut shown = 0;
        let mut more = 0;
        for e in sessions
            .iter()
            .filter(|e| e.kind == Kind::Ssh && !self.selected.contains(&e.id) && e.matches(&q))
        {
            if shown >= PICKER_ROWS {
                more += 1;
                continue;
            }
            shown += 1;
            let id = e.id.clone();
            picker = picker.child(
                focusable_flat(div().id(gpui::ElementId::Name(format!("ro-pick-{id}").into())))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .min_h(px(24.0))
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.selected.contains(&id) {
                            this.selected.push(id.clone());
                        }
                        cx.notify();
                    }))
                    .child(icon("plus", 12.0, color::TEXT_TERTIARY))
                    .child(div().flex_1().min_w_0().truncate().child(e.name.clone()))
                    .when_some(
                        crate::workspace::env_marker(e.environment.as_deref()),
                        |d, m| d.child(m),
                    )
                    .child(Self::caption(e.label())),
            );
        }
        if more > 0 {
            picker = picker.child(Self::caption(list_text(
                HOSTS,
                self.selected.len(),
                tr!("{more} more: refine the filter", more = more),
            )));
        }
        let o = self.flow.options;
        let stop_first = o.stop.first_failure;
        let withhold = o.withhold_command;
        let skip = o.skip_canary;
        Self::section(page_text(HOSTS, trn!(
            n = self.selected.len(),
            one = "Hosts ({n} selected)",
            other = "Hosts ({n} selected)"
        )))
            .child(if self.selected.is_empty() {
                Self::caption(page_text(HOSTS, tr!("Select SSH sessions in the sidebar (⌘/Ctrl-click, Shift-click, a folder), or add them below.")))
                    .into_any_element()
            } else {
                chosen.into_any_element()
            })
            .child(self.filter.clone())
            .child(picker)
            .child(div().h(px(8.0)))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(page_text(COMMAND, tr!(ctx = "run on", "Command"))))
            .child(self.command.clone())
            .child(Self::caption(page_text(COMMAND, tr!(
                "Runs once per host as an SSH exec request in the account's login shell, without a terminal: no rc files, a minimal PATH, nothing can prompt, sudo with requiretty fails. The command text is written to the local audit record unless you tick the box below."
            ))))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(page_text(COMMAND, tr!("Hosts at a time")))
                    .child(div().w(px(48.0)).child(self.concurrency.clone()))
                    .child(page_text(COMMAND, tr!("Time limit per host (s)")))
                    .child(div().w(px(64.0)).child(self.timeout.clone())),
            )
            .child(Self::checkbox("ro-stop", stop_first, tr!("Stop after the first failure")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.flow.options.stop.first_failure = !this.flow.options.stop.first_failure;
                    cx.notify();
                },
            )))
            .child(Self::caption(page_text(COMMAND, tr!("Always stops after 3 sign-in failures in a row, so a wrong key can't lock accounts."))))
            .child(Self::checkbox("ro-withhold", withhold, tr!("Don't record the command text in the audit record (this run)"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.flow.options.withhold_command = !this.flow.options.withhold_command;
                    cx.notify();
                })))
            .child(Self::checkbox("ro-skip", skip, tr!(safety, "Skip the canary (only when every host is tagged non-PROD)"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.flow.options.skip_canary = !this.flow.options.skip_canary;
                    cx.notify();
                })))
            .into_any_element()
    }

    /// Preview rows `range` (targets first, then excluded rows), each exactly `PREVIEW_ROW_H` tall.
    fn preview_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(plan) = self.flow.plan() else {
            return Vec::new();
        };
        let ticks = self.flow.uses_ticks();
        let canary = self.flow.canary();
        let prod_canary = self.flow.prod_canary();
        let n = plan.targets.len();
        let all = n + plan.excluded.len();
        let mut out = Vec::with_capacity(range.len());
        for i in range {
            if i >= n {
                let Some(e) = plan.excluded.get(i - n) else {
                    continue;
                };
                out.push(
                    div()
                        .h(px(PREVIEW_ROW_H))
                        .flex()
                        .items_center()
                        .gap_2()
                        .overflow_hidden()
                        .opacity(0.7)
                        .child(icon("minus", 14.0, color::TEXT_TERTIARY))
                        .child(Self::env_tag(&e.env))
                        .child(
                            div()
                                .w(px(150.0))
                                .flex_none()
                                .truncate()
                                .child(list_text(PREVIEW, i, e.name.clone()).of(all)),
                        )
                        .child(
                            Self::caption(list_text(
                                PREVIEW,
                                i,
                                format!(
                                    "{}{}",
                                    tr!("excluded: {reason}", reason = e.reason.reason()),
                                    e.endpoint
                                        .as_ref()
                                        .map(|p| format!(" ({})", p.display()))
                                        .unwrap_or_default()
                                ),
                            ))
                            .truncate(),
                        )
                        .into_any_element(),
                );
                continue;
            }
            let t = &plan.targets[i];
            let id = t.id;
            let is_prod = t.env.counts_as_prod();
            let included = self.flow.included(id);
            let mut row = div()
                .h(px(PREVIEW_ROW_H))
                .flex()
                .items_center()
                .gap_2()
                .overflow_hidden()
                .when(!included, |d| d.opacity(0.6));
            if is_prod && ticks {
                row = row.child(
                    Self::checkbox(("ro-tick", id), self.flow.is_ticked(id), "").on_click(
                        cx.listener(move |this, ev: &ClickEvent, _, cx| {
                            if let Err(b) = this.flow.toggle_tick(id, activation(ev)) {
                                this.error = Some(b.text());
                            }
                            this.arm_dwell(cx);
                            cx.notify();
                        }),
                    ),
                );
            }
            let mut note = t.auth.describe();
            if !t.jumps.is_empty() {
                note = tr!("via {route} \u{b7} {note}", route = t.route(), note = note);
            }
            if !t.also.is_empty() {
                note.push_str(&format!(
                    " \u{b7} {}",
                    tr!("also selected as {names}", names = t.also.join(", "))
                ));
            }
            row = row
                .child(Self::env_tag(&t.env))
                .child(
                    div()
                        .w(px(150.0))
                        .flex_none()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(list_text(PREVIEW, i, t.name.clone()).of(all)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_family(theme::MONO_FONT)
                                .truncate()
                                .child(list_text(PREVIEW, i, t.endpoint.display())),
                        )
                        .child(Self::caption(list_text(PREVIEW, i, note)).truncate()),
                );
            let canary_label = if Some(id) == canary && !is_prod {
                Some(tr!(ctx = "run plate", "canary"))
            } else if Some(id) == prod_canary {
                Some(tr!(ctx = "run plate", "PROD canary"))
            } else {
                None
            };
            row = match canary_label {
                Some(l) => row.child(plate(l.to_uppercase(), color::ACCENT, false)),
                // C3: any PROD row can be picked up front, before its tick or the typed count.
                None => row.child(
                    ghost(
                        ("ro-canary", id),
                        if is_prod {
                            tr!("Make PROD canary")
                        } else {
                            tr!("Make canary")
                        },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let r = if is_prod {
                            this.flow.set_prod_canary(id)
                        } else {
                            this.flow.set_canary(id)
                        };
                        if let Err(b) = r {
                            this.error = Some(b.text());
                        }
                        this.arm_dwell(cx);
                        cx.notify();
                    })),
                ),
            };
            row = row.child(
                ghost(("ro-remove", id), tr!(ctx = "run on row", "Remove")).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if this.flow.remove_target(id).is_ok() {
                            // The plan changed: the typed count no longer applies (C3).
                            this.typed.update(cx, |t, cx| t.set_text("", cx));
                            this.flow.set_typed_count("");
                            this.reset_results();
                        }
                        this.arm_dwell(cx);
                        cx.notify();
                    },
                )),
            );
            out.push(row.into_any_element());
        }
        out
    }

    fn preview_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(plan) = self.flow.plan() else {
            return div().into_any_element();
        };
        let check = myxterm_runon::check_command(&plan.command);
        let mut notes = Vec::new();
        if check.trailing_newline {
            notes.push(tr!("ends with a newline").to_string());
        }
        if check.hidden > 0 {
            notes.push(trn!(
                n = check.hidden,
                one = "{n} hidden or control character (shown as ⟨…⟩)",
                other = "{n} hidden or control characters (shown as ⟨…⟩)"
            ));
        }
        if check.non_ascii > 0 {
            notes.push(trn!(
                n = check.non_ascii,
                one = "{n} non-ASCII character (look-alikes shown as ⟨U+…⟩)",
                other = "{n} non-ASCII characters (look-alikes shown as ⟨U+…⟩)"
            ));
        }
        let prod = plan.prod_count();
        let users: std::collections::BTreeSet<&str> = plan
            .targets
            .iter()
            .map(|t| t.endpoint.user.as_str())
            .collect();
        let running = plan
            .targets
            .iter()
            .filter(|t| self.flow.included(t.id))
            .count();
        let running_prod = plan
            .targets
            .iter()
            .filter(|t| t.env.counts_as_prod() && self.flow.included(t.id))
            .count();
        let mut header = trn!(
            safety,
            n = plan.targets.len(),
            one = "{n} target ({prod} PROD or environment not set), {excluded} excluded \u{b7} will run on {running} ({running_prod} PROD) \u{b7} users: {users}",
            other = "{n} targets ({prod} PROD or environment not set), {excluded} excluded \u{b7} will run on {running} ({running_prod} PROD) \u{b7} users: {users}",
            prod = prod,
            excluded = plan.excluded.len(),
            running = running,
            running_prod = running_prod,
            users = users.iter().copied().collect::<Vec<_>>().join(", ")
        );
        if users.contains("root") {
            header.push_str(" \u{b7} ");
            header.push_str(tr!(safety, "runs as root on some hosts"));
        }
        let stages = self.flow.planned_stages();
        let stage_text: Vec<String> = stages
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let what = match s.kind {
                    StageKind::Canary => tr!(ctx = "run stage", "canary"),
                    StageKind::Rest => tr!(ctx = "run stage", "the rest"),
                    StageKind::ProdCanary => tr!(ctx = "run stage", "PROD canary"),
                    StageKind::ProdRest => tr!(ctx = "run stage", "the rest of PROD"),
                };
                let names = if s.targets.len() == 1 {
                    plan.targets[s.targets[0]].name.clone()
                } else {
                    trn!(n = s.targets.len(), one = "{n} host", other = "{n} hosts")
                };
                tr!(
                    "{i}. {what}: {names}",
                    i = i + 1,
                    what = what,
                    names = names
                )
            })
            .collect();
        let ticks = self.flow.uses_ticks();
        let all_prod = plan.targets.iter().all(|t| t.env.counts_as_prod());
        let mut s = Self::section(page_text(PREVIEW, tr!(ctx = "run on section", "Preview")))
            .child(Self::caption(page_text(PREVIEW, header)))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(page_text(PREVIEW, tr!("Exact command"))),
            )
            .child(
                div()
                    .p_2()
                    .rounded(px(size::R_MD))
                    .bg(c(color::TERMINAL))
                    .border_1()
                    .border_color(c(color::SEPARATOR))
                    .font_family(theme::MONO_FONT)
                    .child(page_text(
                        PREVIEW,
                        myxterm_runon::command::visible_command(&plan.command),
                    )),
            )
            .when(!notes.is_empty(), |d| {
                d.child(div().text_color(c(color::WARN)).child(page_text(
                    PREVIEW,
                    tr!("Check the command: {notes}.", notes = join_notes(notes)),
                )))
            })
            .child(Self::caption(page_text(
                PREVIEW,
                tr!("Order: {stages}", stages = stage_text.join(" \u{2192} ")),
            )));
        if prod > 0 && ticks {
            s = s.child(Self::caption(page_text(PREVIEW, tr!(
                safety,
                "Tick each PROD host (or host without an environment) to include it; unticked ones don't run."
            ))));
        } else if prod > 0 {
            s = s.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(page_text(
                        PREVIEW,
                        tr!(
                            safety,
                            "Type the number of PROD hosts ({prod}) to include them:",
                            prod = prod
                        ),
                    ))
                    .child(div().w(px(80.0)).child(self.typed.clone())),
            );
        }
        if all_prod && self.flow.prod_canary().is_none() {
            s = s.child(div().text_color(c(color::WARN)).child(page_text(PREVIEW, tr!(
                    safety,
                    "Every target is PROD or has no environment: pick the PROD canary with \"Make PROD canary\"."
                ))));
        }
        if let Some(a) = &self.audit_error {
            s = s.child(
                div()
                    .text_color(c(color::ERROR))
                    .child(page_text(PREVIEW, a.clone())),
            );
        }
        let count = plan.targets.len() + plan.excluded.len();
        s.child(Self::list(
            "ro-preview-list",
            count,
            PREVIEW_ROW_H,
            |this, range, cx| this.preview_rows(range, cx),
            cx,
        ))
        .into_any_element()
    }

    fn result_row(&self, id: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(plan) = self.flow.plan() else {
            return div().into_any_element();
        };
        let t = &plan.targets[id];
        let r = &self.flow.results()[id];
        let (glyph, col) = match r.state.knowledge() {
            _ if r.state.is_ok() => ("status-ok", color::OK),
            Knowledge::Finished => ("status-error", color::ERROR),
            Knowledge::SentOutcomeUnknown => ("warning", color::WARN),
            Knowledge::InProgress => ("clock", color::TEXT_TERTIARY),
            Knowledge::NeverStarted if r.state.is_failure() => ("status-error", color::ERROR),
            Knowledge::NeverStarted => ("minus", color::TEXT_TERTIARY),
        };
        let open = self.open_row == Some(id);
        focusable_flat(div().id(("ro-row", id)))
            .h(px(RESULT_ROW_H))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .overflow_hidden()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .when(open, |d| d.bg(c(color::SELECTED)))
            .hover(|s| s.bg(c(color::HOVER)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_row = if this.open_row == Some(id) {
                    None
                } else {
                    Some(id)
                };
                cx.notify();
            }))
            .child(icon(glyph, 14.0, col))
            // State is a glyph plus a word, never colour alone (S6).
            .child(
                div()
                    .w(px(150.0))
                    .flex_none()
                    .truncate()
                    .text_color(c(col))
                    .child(r.state.word()),
            )
            .child(Self::env_tag(&t.env))
            .child(
                div()
                    .w(px(140.0))
                    .flex_none()
                    .truncate()
                    .child(t.name.clone()),
            )
            .child(
                div()
                    .w(px(180.0))
                    .flex_none()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .child(t.endpoint.display()),
            )
            .child(
                div().w(px(56.0)).flex_none().child(
                    r.state
                        .exit()
                        .map(|e| tr!("exit {code}", code = e))
                        .unwrap_or_default(),
                ),
            )
            .child(
                div()
                    .w(px(56.0))
                    .flex_none()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(
                        r.duration
                            .map(|d| format!("{:.1} s", d.as_secs_f32()))
                            .unwrap_or_default(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(self.first_lines.get(id).cloned().unwrap_or_default()),
            )
            .into_any_element()
    }

    fn result_items(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let running = self.flow.is_running();
        let cached = self.groups.clone();
        let headings = self.headings();
        range
            .filter_map(|i| {
                let item = if running {
                    Item::Row(i)
                } else {
                    *cached.as_ref()?.1.get(i)?
                };
                Some(match item {
                    Item::Row(id) => self.result_row(id, cx),
                    Item::Header(n) => {
                        let g = &cached.as_ref()?.0[n];
                        let col = match g.kind {
                            GroupKind::Unknown => color::WARN,
                            _ => color::TEXT,
                        };
                        div()
                            .h(px(RESULT_ROW_H))
                            .flex()
                            .items_end()
                            .gap_2()
                            .overflow_hidden()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(col))
                            .child(list_text(RESULTS, n, g.header()).of(headings))
                            .when(g.has_canary, |d| {
                                d.child(plate(
                                    tr!(ctx = "run plate", "canary").to_uppercase(),
                                    color::ACCENT,
                                    false,
                                ))
                            })
                            .into_any_element()
                    }
                })
            })
            .collect()
    }

    /// How many headings the results have: the texts of that list. The hosts' rows act on a click.
    fn headings(&self) -> usize {
        self.groups.as_ref().map_or(0, |g| g.0.len())
    }

    /// Groups computed once after a stage ends (never while running, never per frame).
    fn ensure_groups(&mut self) {
        if self.groups.is_some() || self.flow.is_running() || self.flow.plan().is_none() {
            return;
        }
        let canaries: Vec<usize> = self
            .flow
            .stages()
            .iter()
            .filter(|s| s.kind.is_canary())
            .flat_map(|s| s.targets.iter().copied())
            .collect();
        let groups = results::group(self.flow.results(), &canaries);
        let mut items = Vec::new();
        for (gi, g) in groups.iter().enumerate() {
            items.push(Item::Header(gi));
            items.extend(g.members.iter().map(|m| Item::Row(*m)));
        }
        self.groups = Some(Rc::new((groups, items)));
    }

    fn detail(&self) -> Option<AnyElement> {
        let id = self.open_row?;
        let plan = self.flow.plan()?;
        let t = plan.targets.get(id)?;
        let r = self.flow.results().get(id)?;
        let mut d = div()
            .p_3()
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(page_text(
                DETAIL,
                format!("{} · {}", t.name, t.endpoint.display()),
            )));
        if let Some(x) = r.state.detail() {
            d = d.child(Self::caption(page_text(DETAIL, x)));
        }
        if let Some(n) = &r.note {
            d = d.child(Self::caption(page_text(DETAIL, n.clone())));
        }
        d = d.child(Self::caption(page_text(
            DETAIL,
            tr!(
                "connected to {ip} \u{b7} host key {key}",
                ip = r.connected_ip.as_deref().unwrap_or("–"),
                key = r.host_key.as_deref().unwrap_or("–")
            ),
        )));
        for (i, (label, o)) in [("stdout", &r.stdout), ("stderr", &r.stderr)]
            .into_iter()
            .enumerate()
        {
            // l10n: not-ui stream names
            if o.is_empty() {
                continue;
            }
            d = d.child(Self::caption(list_text(DETAIL, i, label))).child(
                div()
                    .p_2()
                    .rounded(px(size::R_MD))
                    .bg(c(color::TERMINAL))
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::UI_SECONDARY))
                    // Untrusted: escapes shown, never interpreted (B7); capped so a frame never lays out megabytes (C5).
                    .child(list_text(
                        DETAIL,
                        i,
                        results::visible(&o.preview(DETAIL_CAP)),
                    )),
            );
        }
        Some(d.into_any_element())
    }

    fn results_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(plan) = self.flow.plan() else {
            return div().into_any_element();
        };
        let summary = results::summary(plan, self.flow.results());
        let mut s = Self::section(page_text(RESULTS, tr!(ctx = "run on", "Results"))).child(
            div()
                .font_weight(FontWeight::MEDIUM)
                // Between the headings of large groups there is none on screen.
                .child(page_text(RESULTS, summary).of(self.headings())),
        );
        if let Some(a) = &self.audit_error {
            s = s.child(
                div()
                    .text_color(c(color::ERROR))
                    .child(page_text(RESULTS, a.clone())),
            );
        }
        if let Some(r) = self.flow.stopped() {
            s = s.child(div().text_color(c(color::WARN)).child(page_text(
                RESULTS,
                tr!(
                    "{reason}. Hosts already running finished; the rest were not started.",
                    reason = capitalize(&r.text())
                ),
            )));
        }
        if let Step::Done(myxterm_runon::EndReason::LaunchFailed(why)) = self.flow.step() {
            s = s.child(div().text_color(c(color::ERROR)).child(page_text(
                RESULTS,
                tr!(
                    "The next stage couldn't start ({why}); nothing of it was sent.",
                    why = why
                ),
            )));
        }
        if self
            .flow
            .results()
            .iter()
            .any(|r| r.state.knowledge() == Knowledge::SentOutcomeUnknown)
        {
            s = s.child(Self::caption(page_text(RESULTS, tr!(
                safety,
                "\"{word}\": the command was sent but the result never came back. Closing the channel usually doesn't stop the remote process; check those hosts.",
                word = "Outcome unknown"
            ))));
        }
        // Stable order while running (S6): plan order, no regrouping under the cursor.
        let count = if self.flow.is_running() {
            plan.targets.len()
        } else {
            self.groups.as_ref().map_or(0, |g| g.1.len())
        };
        s = s.child(Self::list(
            "ro-results-list",
            count,
            RESULT_ROW_H,
            |this, range, cx| this.result_items(range, cx),
            cx,
        ));
        if let Some(d) = self.detail() {
            s = s.child(d);
        }
        s.into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let step = self.flow.step().clone();
        let now = Instant::now();
        let stale = 0; // checked again on press
        let blocker = match &step {
            Step::Preview => self.flow.start_blocker(now, stale),
            Step::Review { .. } => self.flow.continue_blocker(now, stale, false),
            _ => None,
        };
        let label = self.flow.advance_label();
        let hint = div()
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(size::CAPTION))
            .text_color(c(color::TEXT_TERTIARY))
            .child(keycap(if cfg!(target_os = "macos") {
                "⌘↩"
            } else {
                "Ctrl+↩"
            }))
            .child(format!(
                " {}",
                tr!("next step (Enter alone never runs anything)")
            ));
        let mut bar = div().flex().flex_wrap().items_center().gap_3().pt_1();
        match step {
            Step::Running { .. } => {
                bar = bar.child(div().flex_1().child(hint)).child(
                    Workspace::button_kind(
                        "ro-cancel",
                        "close",
                        tr!(button, "Cancel run"),
                        ButtonKind::Danger,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                );
            }
            Step::Preview | Step::Review { .. } => {
                // C2: the run button sits at the left, never in the slot the Preview button occupied (right), so the
                // second click of a double-click on Preview can't land on it; it also waits a dwell.
                let enabled = blocker.is_none();
                bar = bar.child(
                    // Never the default focus; Enter/Space on it are inert (the handler ignores keyboard clicks).
                    Workspace::button_kind(
                        "ro-advance",
                        "chevron-right",
                        label,
                        ButtonKind::Primary,
                    )
                    .when(!enabled, |d| d.opacity(0.5))
                    .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                        this.advance(activation(ev), false, cx)
                    })),
                );
                if matches!(step, Step::Review { .. })
                    && blocker == Some(Blocker::StageFailed)
                    && self
                        .flow
                        .continue_blocker(now + myxterm_runon::flow::DWELL, 0, true)
                        .is_none()
                {
                    bar = bar.child(
                        Workspace::button_kind(
                            "ro-override",
                            "",
                            tr!(button, "Continue although the canary failed"),
                            ButtonKind::Danger,
                        )
                        .on_click(cx.listener(
                            |this, ev: &ClickEvent, _, cx| this.advance(activation(ev), true, cx),
                        )),
                    );
                }
                bar = bar.child(div().flex_1().child(hint)).child(
                    Workspace::button_kind(
                        "ro-back",
                        "",
                        if matches!(step, Step::Preview) {
                            tr!(button, ctx = "run on", "Edit")
                        } else {
                            tr!(button, "End run here")
                        },
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if matches!(this.flow.step(), Step::Preview) {
                            this.back_to_compose(cx);
                        } else {
                            this.cancel(cx);
                        }
                    })),
                );
            }
            Step::Compose | Step::Done(_) => {
                bar = bar.child(div().flex_1().child(hint));
                if matches!(step, Step::Done(_)) {
                    bar = bar
                        .child(
                            Workspace::button_kind(
                                "ro-tsv",
                                "download",
                                tr!(button, "Export TSV…"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.export(false, cx))),
                        )
                        .child(
                            Workspace::button_kind(
                                "ro-json",
                                "download",
                                tr!(button, "Export JSON…"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.export(true, cx))),
                        )
                        .child(
                            Workspace::button_kind(
                                "ro-new",
                                "",
                                tr!(button, "New run"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.back_to_compose(cx))),
                        );
                }
                bar = bar.child(
                    Workspace::button_kind(
                        "ro-preview",
                        "chevron-right",
                        tr!(button, ctx = "run on", "Preview"),
                        ButtonKind::Primary,
                    )
                    .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                        this.advance(activation(ev), false, cx)
                    })),
                );
            }
        }
        let mut d = div().flex().flex_col().gap_1();
        if let Some(b) = blocker.filter(|b| !matches!(b, Blocker::Dwell(_))) {
            d = d.child(
                div()
                    .text_color(c(color::WARN))
                    .child(page_text(NOTES, b.text())),
            );
        }
        if let Some(e) = &self.error {
            d = d.child(
                div()
                    .text_color(c(color::ERROR))
                    .child(page_text(NOTES, e.clone())),
            );
        }
        if let Some(i) = &self.info {
            d = d.child(Self::caption(page_text(NOTES, i.clone())));
        }
        if let Some(n) = &self.flow.notice {
            d = d.child(Self::caption(page_text(NOTES, n.clone())));
        }
        d.child(bar).into_any_element()
    }
}

/// A small text-only ghost button with its own id (rows repeat it).
fn ghost(id: impl Into<gpui::ElementId>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    focusable_flat(div().id(id))
        .h(px(24.0))
        .px_2()
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_MD))
        .cursor_pointer()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::TEXT_SECONDARY))
        .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
        .child(label)
}

/// The command notes of the preview, one after the other ("a; b").
fn join_notes(parts: Vec<String>) -> String {
    let mut it = parts.into_iter();
    let Some(first) = it.next() else {
        return String::new();
    };
    it.fold(first, |acc, p| {
        tr!(ctx = "list", "{list}; {item}", list = acc, item = p)
    })
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Exported results hold remote output: owner-only (S9), also when an existing file is overwritten. Never follows a
/// link at the path's place.
fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    // Private temp file, synced, renamed into place: no truncate-then-write, no link followed (R1 S9).
    myxterm_sessionlog::save_atomic(path, |w| w.write_all(data))
}

impl Render for RunOnView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_groups();
        let step = self.flow.step().clone();
        let body = match step {
            Step::Compose => self.compose(cx),
            Step::Preview => self.preview_view(cx),
            Step::Running { .. } | Step::Review { .. } | Step::Done(_) => self.results_view(cx),
        };
        let header = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(page_text(PAGE, tr!("Run command on hosts"))),
            )
            .child(Self::caption(page_text(PAGE, tr!(
                "Preview, then one canary host, then the rest after you look. PROD hosts come last and each needs a tick. Nothing runs until you press the run button."
            ))));
        let page = div()
            .id("run-on")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_key_up(cx.listener(Self::on_key_up))
            .size_full()
            .overflow_y_scroll()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .flex()
            .justify_center()
            .items_start() // BUG-098: the page keeps its own height, so it scrolls
            .child(
                div()
                    .w_full()
                    .max_w(px(size::TOOL_PAGE + 200.0))
                    .px_6()
                    .py_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(header)
                    .child(body)
                    .child(self.footer(cx)),
            );
        // BUG-110: the scroll position and the scrollbar.
        self.scroll.wrap(page)
    }
}

impl Drop for RunOnView {
    fn drop(&mut self) {
        // Closing the tab during a run behaves as Cancel (B8); the end record says which hosts had the command in
        // flight (S4: their own host lines would come from the event task, which ends with the view).
        if let Some(s) = self.stage.take() {
            s.cancel();
        }
        if let (Some(w), Some(p)) = (self.audit.take(), self.flow.plan()) {
            let in_flight: Vec<&str> = match self.flow.step() {
                Step::Running { stage } => self
                    .flow
                    .stages()
                    .get(*stage)
                    .map(|s| {
                        s.targets
                            .iter()
                            .filter(|i| !self.flow.results()[**i].state.is_terminal())
                            .map(|i| p.targets[*i].name.as_str())
                            .collect()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            let reason = if in_flight.is_empty() {
                "tab closed".to_string() // l10n: not-ui recorded in the audit record
            } else {
                format!(
                    // l10n: not-ui recorded in the audit record
                    "tab closed during the run; outcome unknown or not started on: {}",
                    in_flight.join(", ")
                )
            };
            let _ = w.end(&reason, &results::summary(p, self.flow.results()));
        }
    }
}

#[cfg(test)]
impl RunOnView {
    pub fn command_for_test(&self, cx: &App) -> String {
        self.command.read(cx).text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_clicks_map_to_inert_activations() {
        assert!(!Activation::Enter.is_deliberate());
        assert!(!Activation::Space.is_deliberate());
        assert!(!Activation::Chord { repeat: true }.is_deliberate());
        assert!(Activation::Pointer.is_deliberate());
    }

    /// Every run button handler maps keyboard clicks through `activation`, so Enter/Space on a focused run button
    /// can never advance (B4 b); the chord goes through the guard, never straight from `is_held` (C1).
    #[test]
    fn run_buttons_go_through_the_activation_gate() {
        let src = include_str!("run_on_view.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        for id in ["\"ro-advance\"", "\"ro-preview\"", "\"ro-override\""] {
            let at = code.find(id).unwrap_or_else(|| panic!("{id} missing"));
            let handler = &code[at..at + 400];
            assert!(
                handler.contains("activation(ev)"),
                "{id} must use activation(ev)"
            );
        }
        assert!(!code.contains("\"escape\""), "Esc never cancels a run");
        assert!(code.contains("self.chord.key_down("));
        assert!(!code.contains("repeat: ev.is_held"));
    }

    /// C2: the run button and the Preview button never share a footer slot (left vs right).
    #[test]
    fn preview_and_run_buttons_are_in_different_slots() {
        let src = include_str!("run_on_view.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        let footer = &code[code.find("fn footer(").unwrap()..];
        let review = &footer[footer.find("Step::Preview | Step::Review").unwrap()..];
        let compose = &footer[footer.find("Step::Compose | Step::Done(_) =>").unwrap()..];
        // In Preview/Review the advance button is the first child; the spacer comes after it.
        assert!(review.find("\"ro-advance\"").unwrap() < review.find("flex_1()").unwrap());
        // In Compose the spacer comes first and Preview is pushed to the right.
        assert!(compose.find("flex_1()").unwrap() < compose.find("\"ro-preview\"").unwrap());
    }

    #[test]
    fn exports_are_owner_only_even_when_overwriting() {
        let p = std::env::temp_dir().join(format!("myxterm-run-export-{}.tsv", std::process::id()));
        let _ = std::fs::remove_file(&p);
        std::fs::write(&p, b"old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_private(&p, b"a\tb\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(std::fs::read(&p).unwrap(), b"a\tb\n");
        let _ = std::fs::remove_file(&p);
    }

    /// The list before a run draws the hosts on screen: "Copy all" of a long one says that it isn't all.
    #[gpui::test]
    fn a_long_preview_is_not_copied_in_part_silently(cx: &mut gpui::TestAppContext) {
        use myxterm_runon::{AuthPlan, Candidate, Endpoint, Resolved};
        cx.update(crate::select_text::init);
        let sessions: SessionSource = Rc::new(|_| Vec::new());
        let logs: LogRoot = Rc::new(|_| Err("no logs in tests".into()));
        let (view, cx) = cx.add_window_view(|_, cx| RunOnView::new(Vec::new(), sessions, logs, cx));
        cx.simulate_resize(gpui::size(px(1200.0), px(1000.0)));
        for (hosts, all) in [(2, true), (200, false)] {
            let host = |n: usize| Candidate {
                session_id: format!("s{n}"),
                name: format!("lab-{n}"),
                folder: Vec::new(),
                env: Env::from_tag(Some("lab")),
                resolved: Ok(Resolved {
                    certificates: Vec::new(),
                    endpoint: Endpoint::new("192.0.2.7", 1000 + n as u16, "ops"),
                    jumps: Vec::new(),
                    auth: AuthPlan::Agent,
                }),
            };
            view.update(cx, |v, cx| {
                let plan = RunPlan::build("r1", "uptime", (0..hosts).map(host).collect());
                v.flow = Flow::new();
                v.flow.preview(plan, Activation::Pointer).expect("preview");
                cx.notify();
            });
            let (_, left_out) = crate::select_text::testing::copy_all("lab-0", cx);
            assert_eq!(left_out, !all, "{hosts}");
        }
    }

    /// The results: a group's heading is far below when many hosts said the same, and there is none on screen in the middle
    /// of such a group. "Copy all" says so each time.
    #[gpui::test]
    fn headings_of_results_are_not_left_out_silently(cx: &mut gpui::TestAppContext) {
        use crate::select_text::testing::copy_all;
        use myxterm_runon::{AuthPlan, Candidate, Endpoint, HostResult, HostState, Resolved};
        cx.update(crate::select_text::init);
        let sessions: SessionSource = Rc::new(|_| Vec::new());
        let logs: LogRoot = Rc::new(|_| Err("no logs in tests".into()));
        let (view, cx) = cx.add_window_view(|_, cx| RunOnView::new(Vec::new(), sessions, logs, cx));
        cx.simulate_resize(gpui::size(px(1200.0), px(1000.0)));
        // So many hosts print one thing, and as many another.
        for (hosts, all) in [(2, true), (60, false)] {
            let host = |n: usize| Candidate {
                session_id: format!("s{n}"),
                name: format!("lab-{n}"),
                folder: Vec::new(),
                env: Env::from_tag(Some("lab")),
                resolved: Ok(Resolved {
                    certificates: Vec::new(),
                    endpoint: Endpoint::new("192.0.2.7", 1000 + n as u16, "ops"),
                    jumps: Vec::new(),
                    auth: AuthPlan::Agent,
                }),
            };
            let summary = view.update(cx, |v, cx| {
                let plan = RunPlan::build("r1", "uptime", (0..2 * hosts).map(host).collect());
                v.flow = Flow::new();
                v.flow.preview(plan, Activation::Pointer).expect("preview");
                v.reset_results();
                v.flow.set_audit_ok(true);
                let soon = Instant::now() + myxterm_runon::flow::DWELL;
                v.flow.start(Activation::Pointer, soon, 0).expect("start");
                for target in 0..2 * hosts {
                    let mut result = HostResult::new(HostState::Finished {
                        exit: Some(0),
                        signal: None,
                    });
                    let out: &[u8] = if target < hosts { b"up" } else { b"down" };
                    (result.stdout.head, result.stdout.total) = (Arc::from(out), out.len() as u64);
                    let result = Box::new(result);
                    v.on_event(RunEvent::Host { target, result }, cx);
                }
                v.on_event(RunEvent::StageDone { cancelled: false }, cx);
                cx.notify();
                results::summary(v.flow.plan().expect("plan"), v.flow.results())
            });
            let (lines, left_out) = copy_all(&summary, cx);
            assert_eq!(left_out, !all, "{hosts}");
            if !all {
                // In the middle of the first group.
                cx.simulate_event(gpui::ScrollEvent {
                    position: gpui::point(px(600.0), px(400.0)),
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-800.0))),
                    ..Default::default()
                });
                // The only heading that was copied is out of sight now.
                assert_eq!(copy_all(&summary, cx), (lines - 1, true));
            }
        }
    }

    /// What a host printed can be marked and copied, and the line above the results.
    #[gpui::test]
    fn output_can_be_selected_and_copied(cx: &mut gpui::TestAppContext) {
        use crate::select_text::testing::mark_and_copy;
        use myxterm_runon::{AuthPlan, Candidate, Endpoint, HostResult, HostState, Resolved};
        cx.update(crate::select_text::init);
        let sessions: SessionSource = Rc::new(|_| Vec::new());
        let logs: LogRoot = Rc::new(|_| Err("no logs in tests".into()));
        let (view, cx) = cx.add_window_view(|_, cx| RunOnView::new(Vec::new(), sessions, logs, cx));
        cx.simulate_resize(gpui::size(px(1200.0), px(1000.0)));
        let host = Candidate {
            session_id: "a".into(),
            name: "lab-1".into(),
            folder: Vec::new(),
            env: Env::from_tag(Some("lab")),
            resolved: Ok(Resolved {
                certificates: Vec::new(),
                endpoint: Endpoint::new("192.0.2.7", 22, "ops"),
                jumps: Vec::new(),
                auth: AuthPlan::Agent,
            }),
        };
        let summary = view.update(cx, |v, cx| {
            let plan = RunPlan::build("r1", "uptime", vec![host]);
            v.flow.preview(plan, Activation::Pointer).expect("preview");
            v.reset_results();
            v.flow.set_audit_ok(true);
            let soon = Instant::now() + myxterm_runon::flow::DWELL;
            v.flow.start(Activation::Pointer, soon, 0).expect("start");
            let state = HostState::Finished {
                exit: Some(0),
                signal: None,
            };
            let mut result = HostResult::new(state);
            result.stdout.head = Arc::from(&b"up 12 days"[..]);
            result.stdout.total = 10;
            v.on_event(
                RunEvent::Host {
                    target: 0,
                    result: Box::new(result),
                },
                cx,
            );
            v.on_event(RunEvent::StageDone { cancelled: false }, cx);
            v.open_row = Some(0);
            results::summary(v.flow.plan().expect("plan"), v.flow.results())
        });
        for text in ["up 12 days", "lab-1 \u{b7} ops@192.0.2.7:22", &summary] {
            assert_eq!(mark_and_copy(text, cx), text);
        }
    }
}
