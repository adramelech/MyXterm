//! The step and confirmation state machine (B2, B3, B4, Q1, UI_SPEC §11 row "Run-on-N").
//!
//! ```text
//! Compose ──preview()──▶ Preview ──start()──▶ Running(stage 0) ──stage_done()──▶ Review(stage 0)
//!                          ▲   (PROD ticks / typed count,           │ continue_run() after DWELL, stage ok
//!                          │    canary picks, row removal)          ▼
//!                       edit() ◀── any edit before hosts ran   Running(stage 1) … ──▶ Done
//! ```
//!
//! Stages (Q1): non-PROD canary → rest of non-PROD → PROD canary → rest of PROD. Untagged targets are PROD (B3).
//! Floor for three non-PROD hosts: three advances (preview, canary, continue); each PROD host adds a tick.
//!
//! Every advance takes an [`Activation`]; only a pointer click or a fresh press of the run chord counts (B4 a, b).

use crate::outcome::{HostResult, HostState, StopReason, StopRule, StopTracker};
use crate::plan::{Exclusion, RunPlan};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// Minimum time a stage result is on screen before Continue can be used (B4 c).
pub const DWELL: Duration = Duration::from_secs(1);
/// Up to this many PROD targets, each has its own tick; above it, the PROD count is typed (B2).
pub const PROD_TICK_LIMIT: usize = 10;
pub const DEFAULT_CONCURRENCY: usize = 5;
pub const MAX_CONCURRENCY: usize = 20;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// The per-host time limit is bounded (S1).
pub const MAX_TIMEOUT: Duration = Duration::from_secs(3600);

/// How an advance was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activation {
    /// A mouse or touch click on the button.
    Pointer,
    /// The run chord (⌘↩ / Ctrl+Enter). `repeat` is the OS key auto-repeat of a held chord.
    Chord { repeat: bool },
    /// Plain Enter on a focused run button.
    Enter,
    /// Space on a focused run button.
    Space,
}

impl Activation {
    /// Only a click or a fresh chord press advances (B4 a, b). Plain Enter never executes in any step.
    pub fn is_deliberate(self) -> bool {
        matches!(
            self,
            Activation::Pointer | Activation::Chord { repeat: false }
        )
    }
}

/// A run chord counts only this long after the previous chord key-down (accepted or not).
pub const CHORD_GAP: Duration = Duration::from_millis(1000);

/// Turns raw run-chord key events into deliberate presses without trusting the OS auto-repeat flag (C1: gpui's X11
/// backend reports every repeat as a fresh press, and X11 synthesises key releases during repeat).
///
/// A chord key-down counts only when (a) the OS does not mark it as a repeat, (b) a key-up of the chord was seen since
/// the last accepted press, and (c) no chord key-down arrived in the previous [`CHORD_GAP`]. Every key-down, accepted
/// or ignored, restarts that window, so a held chord (repeating faster than once a second) never counts again however
/// the platform reports it. The gap is longer than common initial repeat delays (macOS, Windows, X11, Wayland).
#[derive(Debug, Clone)]
pub struct ChordGuard {
    last_down: Option<Instant>,
    released: bool,
}

impl Default for ChordGuard {
    fn default() -> ChordGuard {
        ChordGuard {
            last_down: None,
            released: true,
        }
    }
}

impl ChordGuard {
    /// A run-chord key-down at `now`; true when it is a deliberate press.
    pub fn key_down(&mut self, now: Instant, os_repeat: bool) -> bool {
        let quiet = self
            .last_down
            .is_none_or(|t| now.saturating_duration_since(t) >= CHORD_GAP);
        let ok = !os_repeat && quiet && self.released;
        self.last_down = Some(now);
        if ok {
            self.released = false;
        }
        ok
    }

    /// The chord's key (Enter) went up.
    pub fn key_up(&mut self) {
        self.released = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageKind {
    /// One non-PROD host.
    Canary,
    /// The other non-PROD hosts.
    Rest,
    /// One PROD host, after every non-PROD host.
    ProdCanary,
    /// The other PROD hosts.
    ProdRest,
}

impl StageKind {
    pub fn is_canary(self) -> bool {
        matches!(self, StageKind::Canary | StageKind::ProdCanary)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub kind: StageKind,
    pub targets: Vec<usize>,
}

/// Run options chosen in Compose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub concurrency: usize,
    pub timeout: Duration,
    pub stop: StopRule,
    /// Skip the canary: honoured only when every target is explicitly non-PROD (B3). Per run, never a setting.
    pub skip_canary: bool,
    /// Don't write the command text into the audit record (B9): its length and a "withheld" marker are recorded.
    pub withhold_command: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            concurrency: DEFAULT_CONCURRENCY,
            timeout: DEFAULT_TIMEOUT,
            stop: StopRule::default(),
            skip_canary: false,
            withhold_command: false,
        }
    }
}

impl Options {
    /// Clamped to the allowed ranges.
    pub fn bounded(mut self) -> Options {
        self.concurrency = self.concurrency.clamp(1, MAX_CONCURRENCY);
        self.timeout = self.timeout.clamp(Duration::from_secs(1), MAX_TIMEOUT);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    Completed,
    Cancelled,
    Stopped(StopReason),
    /// The selected sessions changed after hosts had already run.
    PlanChanged(usize),
    /// A stage could not be started (engine unavailable, audit record refused for PROD): nothing of it was sent.
    LaunchFailed(String),
}

impl EndReason {
    pub fn text(&self) -> String {
        match self {
            EndReason::Completed => "completed".into(),
            EndReason::Cancelled => "cancelled".into(),
            EndReason::Stopped(r) => r.text(),
            EndReason::PlanChanged(n) => {
                format!("{n} targets changed since preview; the run was ended")
            }
            EndReason::LaunchFailed(why) => format!("the next stage could not start: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Compose,
    Preview,
    Running {
        stage: usize,
    },
    /// A stage finished; its result is on screen since `shown_at`.
    Review {
        stage: usize,
        shown_at: Instant,
    },
    Done(EndReason),
}

/// Why an advance is not possible now. The UI shows the text next to the disabled button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocker {
    NotNow,
    NotDeliberate,
    NoTargets,
    /// PROD targets still unticked (only up to [`PROD_TICK_LIMIT`]; unticked ones are excluded when the run starts,
    /// but at least one target must remain).
    TypedCountMismatch {
        expected: usize,
    },
    /// Every target is PROD: the canary must be picked explicitly.
    PickProdCanary,
    /// The audit record can't be written, and the run includes PROD (B9).
    AuditUnavailable,
    /// The selected sessions changed since Preview.
    PlanChanged(usize),
    /// Too soon after the result appeared.
    Dwell(Duration),
    /// The canary (or an earlier host) did not finish with exit 0.
    StageFailed,
    /// The override exists only when no target is PROD.
    OverrideNotAllowed,
}

impl Blocker {
    pub fn text(&self) -> String {
        match self {
            Blocker::NotNow => "Not available in this step.".into(),
            Blocker::NotDeliberate => "Click the button or press the run shortcut once.".into(),
            Blocker::NoTargets => "No host would run the command.".into(),
            Blocker::TypedCountMismatch { expected } => {
                format!("Type the number of PROD hosts ({expected}) to include them.")
            }
            Blocker::PickProdCanary => {
                "Every target is PROD or has no environment: pick the canary host.".into()
            }
            Blocker::AuditUnavailable => {
                "The audit record can't be written, so runs that include PROD hosts are blocked."
                    .into()
            }
            Blocker::PlanChanged(n) => format!("{n} targets changed since preview: preview again."),
            Blocker::Dwell(_) => "Read the result first.".into(),
            Blocker::StageFailed => {
                "The canary didn't finish with exit 0, so the run can't continue.".into()
            }
            Blocker::OverrideNotAllowed => {
                "Continuing after a failed canary isn't possible when PROD hosts are included."
                    .into()
            }
        }
    }
}

/// One run's state. Owns the plan, the per-target choices made in Preview and every host's result.
#[derive(Debug, Clone)]
pub struct Flow {
    pub options: Options,
    plan: Option<RunPlan>,
    step: Step,
    /// Ticked PROD targets (by id), when ticks are used.
    ticked: BTreeSet<usize>,
    /// The typed PROD count, when more than [`PROD_TICK_LIMIT`] PROD targets.
    typed: String,
    canary: Option<usize>,
    prod_canary: Option<usize>,
    stages: Vec<Stage>,
    results: Vec<HostResult>,
    stop: StopTracker,
    /// The audit writer is working (set by the app after opening it).
    audit_ok: bool,
    /// A note for the user after an edit discarded a result.
    pub notice: Option<String>,
    /// Advances made in this run (for the floor test).
    pub advances: usize,
    /// When the Preview was shown or last changed (tick, removal, canary pick, typed count): "Run canary" waits
    /// [`DWELL`] after it, so a double-click or a double chord on Preview can never run anything (C2).
    changed_at: Instant,
}

impl Default for Flow {
    fn default() -> Flow {
        Flow::new()
    }
}

impl Flow {
    pub fn new() -> Flow {
        Flow {
            options: Options::default(),
            plan: None,
            step: Step::Compose,
            ticked: BTreeSet::new(),
            typed: String::new(),
            canary: None,
            prod_canary: None,
            stages: Vec::new(),
            results: Vec::new(),
            stop: StopTracker::default(),
            audit_ok: false,
            notice: None,
            advances: 0,
            changed_at: Instant::now(),
        }
    }

    pub fn step(&self) -> &Step {
        &self.step
    }

    pub fn plan(&self) -> Option<&RunPlan> {
        self.plan.as_ref()
    }

    pub fn stages(&self) -> &[Stage] {
        &self.stages
    }

    pub fn results(&self) -> &[HostResult] {
        &self.results
    }

    pub fn is_running(&self) -> bool {
        matches!(self.step, Step::Running { .. })
    }

    /// Any host has gone past Queued (something may have been sent).
    pub fn anything_started(&self) -> bool {
        self.results
            .iter()
            .any(|r| !matches!(r.state, HostState::Queued | HostState::Excluded { .. }))
    }

    pub fn set_audit_ok(&mut self, ok: bool) {
        self.audit_ok = ok;
    }

    pub fn audit_ok(&self) -> bool {
        self.audit_ok
    }

    // ---- Compose → Preview ---------------------------------------------------------------------------------------

    /// Advance 1: shows the plan. Nothing runs.
    pub fn preview(&mut self, plan: RunPlan, how: Activation) -> Result<(), Blocker> {
        if !how.is_deliberate() {
            return Err(Blocker::NotDeliberate);
        }
        if !matches!(self.step, Step::Compose | Step::Preview | Step::Done(_)) {
            return Err(Blocker::NotNow);
        }
        self.load(plan);
        self.advances = 1;
        Ok(())
    }

    fn load(&mut self, plan: RunPlan) {
        self.results = plan
            .targets
            .iter()
            .map(|_| HostResult::new(HostState::Queued))
            .collect();
        self.ticked.clear();
        self.typed.clear();
        self.prod_canary = None;
        // Default canary: a non-PROD host (shown as a named row the user can change). All-PROD runs get none (Q1).
        self.canary = plan
            .targets
            .iter()
            .find(|t| !t.env.counts_as_prod())
            .map(|t| t.id);
        self.stages.clear();
        self.stop = StopTracker::new(self.options.stop);
        self.plan = Some(plan);
        self.step = Step::Preview;
        self.changed_at = Instant::now();
    }

    /// Any edit (command text, options, target set) discards the plan and every result not yet run, and returns to
    /// Compose (B4 e). Refused while hosts are running. After hosts ran, the run ends first; its audit record stays.
    pub fn edit(&mut self) -> Result<(), Blocker> {
        match self.step {
            Step::Running { .. } => Err(Blocker::NotNow),
            Step::Compose => Ok(()),
            Step::Preview => {
                self.plan = None;
                self.step = Step::Compose;
                Ok(())
            }
            Step::Review { .. } | Step::Done(_) => {
                if self.anything_started() {
                    self.notice = Some(
                        "The previous run's results were discarded; its audit record is kept."
                            .into(),
                    );
                }
                self.plan = None;
                self.results.clear();
                self.stages.clear();
                self.step = Step::Compose;
                Ok(())
            }
        }
    }

    // ---- Preview choices -----------------------------------------------------------------------------------------

    fn in_preview(&self) -> Result<&RunPlan, Blocker> {
        match (&self.step, &self.plan) {
            (Step::Preview, Some(p)) => Ok(p),
            _ => Err(Blocker::NotNow),
        }
    }

    /// PROD targets use per-host ticks (true) or a typed count (false).
    pub fn uses_ticks(&self) -> bool {
        self.plan
            .as_ref()
            .is_none_or(|p| p.prod_count() <= PROD_TICK_LIMIT)
    }

    pub fn is_ticked(&self, id: usize) -> bool {
        self.ticked.contains(&id)
    }

    /// Ticks or unticks one PROD target. Each tick is one deliberate act (UI_SPEC §11: +1 per PROD host).
    pub fn toggle_tick(&mut self, id: usize, how: Activation) -> Result<(), Blocker> {
        if !matches!(how, Activation::Pointer | Activation::Space) {
            // A checkbox may be toggled with Space; the run chord never ticks.
            return Err(Blocker::NotDeliberate);
        }
        let p = self.in_preview()?;
        if !self.uses_ticks() || !p.targets.get(id).is_some_and(|t| t.env.counts_as_prod()) {
            return Err(Blocker::NotNow);
        }
        self.changed_at = Instant::now();
        if !self.ticked.remove(&id) {
            self.ticked.insert(id);
            self.advances += 1;
        } else {
            self.advances = self.advances.saturating_sub(1);
            if self.prod_canary == Some(id) {
                self.prod_canary = None;
            }
        }
        Ok(())
    }

    /// The typed PROD count (from the field, on every change). A change restarts the Preview dwell.
    pub fn set_typed_count(&mut self, text: &str) {
        let t: String = text.trim().chars().take(6).collect();
        if t != self.typed {
            self.typed = t;
            self.changed_at = Instant::now();
        }
    }

    pub fn typed_count(&self) -> &str {
        &self.typed
    }

    fn typed_matches(&self) -> bool {
        self.plan.as_ref().is_some_and(|p| {
            // Digits only: "+11" or " 11 " typed elsewhere never count (S12).
            !self.typed.is_empty()
                && self.typed.bytes().all(|b| b.is_ascii_digit())
                && self.typed.parse::<usize>().ok() == Some(p.prod_count())
        })
    }

    /// PROD targets that will run: ticked ones, or all when the typed count matches.
    fn prod_included(&self, id: usize) -> bool {
        if self.uses_ticks() {
            self.ticked.contains(&id)
        } else {
            self.typed_matches()
        }
    }

    /// Whether target `id` would run with the current choices.
    pub fn included(&self, id: usize) -> bool {
        self.plan
            .as_ref()
            .and_then(|p| p.targets.get(id))
            .is_some_and(|t| !t.env.counts_as_prod() || self.prod_included(id))
    }

    pub fn canary(&self) -> Option<usize> {
        self.canary
    }

    pub fn prod_canary(&self) -> Option<usize> {
        self.prod_canary
    }

    /// Picks the non-PROD canary. In Preview only.
    pub fn set_canary(&mut self, id: usize) -> Result<(), Blocker> {
        let p = self.in_preview()?;
        if !p.targets.get(id).is_some_and(|t| !t.env.counts_as_prod()) {
            return Err(Blocker::NotNow);
        }
        self.canary = Some(id);
        self.changed_at = Instant::now();
        Ok(())
    }

    /// Picks the PROD canary (required when every target is PROD). Any PROD row can be picked up front, before its
    /// tick or the typed count (C3); it is used only if it is included when the run starts.
    pub fn set_prod_canary(&mut self, id: usize) -> Result<(), Blocker> {
        let p = self.in_preview()?;
        if !p.targets.get(id).is_some_and(|t| t.env.counts_as_prod()) {
            return Err(Blocker::NotNow);
        }
        self.prod_canary = Some(id);
        self.changed_at = Instant::now();
        Ok(())
    }

    /// Removes a row (S3: removing, never adding). Every per-target choice is reset since ids change.
    pub fn remove_target(&mut self, id: usize) -> Result<(), Blocker> {
        let p = self.in_preview()?.without(id);
        let opts = self.options;
        self.load(p);
        self.options = opts;
        Ok(())
    }

    /// Why "Run canary" is disabled, if it is.
    pub fn start_blocker(&self, now: Instant, stale: usize) -> Option<Blocker> {
        let p = match self.in_preview() {
            Ok(p) => p,
            Err(b) => return Some(b),
        };
        if stale > 0 {
            return Some(Blocker::PlanChanged(stale));
        }
        let prod = p.prod_count();
        if prod > PROD_TICK_LIMIT && !self.typed_matches() && p.targets.len() == prod {
            return Some(Blocker::TypedCountMismatch { expected: prod });
        }
        let run: Vec<usize> = p
            .targets
            .iter()
            .map(|t| t.id)
            .filter(|id| self.included(*id))
            .collect();
        if run.is_empty() {
            return Some(if prod > PROD_TICK_LIMIT {
                Blocker::TypedCountMismatch { expected: prod }
            } else {
                Blocker::NoTargets
            });
        }
        let any_prod = run.iter().any(|id| p.targets[*id].env.counts_as_prod());
        if any_prod && !self.audit_ok {
            return Some(Blocker::AuditUnavailable);
        }
        let any_non_prod = run.iter().any(|id| !p.targets[*id].env.counts_as_prod());
        if any_prod && !any_non_prod && !self.prod_canary.is_some_and(|c| run.contains(&c)) {
            return Some(Blocker::PickProdCanary);
        }
        let waited = now.saturating_duration_since(self.changed_at);
        if waited < DWELL {
            return Some(Blocker::Dwell(DWELL - waited));
        }
        None
    }

    /// The stages the run would have, with the current choices (shown in Preview).
    pub fn planned_stages(&self) -> Vec<Stage> {
        let Some(p) = &self.plan else {
            return Vec::new();
        };
        let run: Vec<usize> = p
            .targets
            .iter()
            .map(|t| t.id)
            .filter(|id| self.included(*id))
            .collect();
        let (prod, non): (Vec<usize>, Vec<usize>) = run
            .into_iter()
            .partition(|id| p.targets[*id].env.counts_as_prod());
        let mut stages = Vec::new();
        if !non.is_empty() {
            let skip = self.options.skip_canary && prod.is_empty() && p.all_explicitly_non_prod();
            if skip {
                stages.push(Stage {
                    kind: StageKind::Rest,
                    targets: non,
                });
            } else {
                let c = self.canary.filter(|c| non.contains(c)).unwrap_or(non[0]);
                stages.push(Stage {
                    kind: StageKind::Canary,
                    targets: vec![c],
                });
                let rest: Vec<usize> = non.into_iter().filter(|i| *i != c).collect();
                if !rest.is_empty() {
                    stages.push(Stage {
                        kind: StageKind::Rest,
                        targets: rest,
                    });
                }
            }
        }
        if !prod.is_empty() {
            // Mixed runs default to the first included PROD target; all-PROD runs need an explicit pick (blocked above).
            let pc = self
                .prod_canary
                .filter(|c| prod.contains(c))
                .unwrap_or(prod[0]);
            stages.push(Stage {
                kind: StageKind::ProdCanary,
                targets: vec![pc],
            });
            let rest: Vec<usize> = prod.into_iter().filter(|i| *i != pc).collect();
            if !rest.is_empty() {
                stages.push(Stage {
                    kind: StageKind::ProdRest,
                    targets: rest,
                });
            }
        }
        stages
    }

    /// Advance 2: freezes the stages and starts the first one. Returns the target ids to run now. The app must have
    /// written the audit start record before calling this (B9) and passes how many sessions changed since Preview.
    pub fn start(
        &mut self,
        how: Activation,
        now: Instant,
        stale: usize,
    ) -> Result<Vec<usize>, Blocker> {
        if !how.is_deliberate() {
            return Err(Blocker::NotDeliberate);
        }
        if let Some(b) = self.start_blocker(now, stale) {
            if let Blocker::PlanChanged(_) = b {
                self.plan = None;
                self.step = Step::Compose;
            }
            return Err(b);
        }
        self.stages = self.planned_stages();
        let plan = self.plan.as_ref().ok_or(Blocker::NotNow)?;
        for t in &plan.targets {
            if !self.included(t.id) {
                self.results[t.id].state = HostState::Excluded {
                    reason: Exclusion::ProdNotTicked,
                };
            }
        }
        self.advances += 1;
        self.step = Step::Running { stage: 0 };
        Ok(self.stages[0].targets.clone())
    }

    // ---- Running --------------------------------------------------------------------------------------------------

    /// A host's state changed (from the runner). Terminal states feed the stop rules; returns the reason the first
    /// time a rule fires (the app then stops starting new hosts; ones in flight finish, B8).
    pub fn update_host(&mut self, id: usize, result: HostResult) -> Option<StopReason> {
        let slot = self.results.get_mut(id)?;
        if slot.state.is_terminal() {
            return None; // never overwrite a final state
        }
        let terminal = result.state.is_terminal();
        let state = result.state.clone();
        *slot = result;
        if terminal {
            self.stop.record(&state)
        } else {
            None
        }
    }

    pub fn stopped(&self) -> Option<&StopReason> {
        self.stop.stopped()
    }

    /// A copy of the stop rules' state for the runner of the next stage (same rules, same order).
    pub fn tracker(&self) -> StopTracker {
        self.stop.clone()
    }

    /// The runner finished the current stage (every host terminal). Moves to Review, or Done for the last stage, a
    /// fired stop rule or a cancel.
    pub fn stage_done(&mut self, now: Instant, cancelled: bool) {
        let Step::Running { stage } = self.step else {
            return;
        };
        let end = if cancelled {
            Some(EndReason::Cancelled)
        } else if let Some(r) = self.stop.stopped() {
            Some(EndReason::Stopped(r.clone()))
        } else if stage + 1 >= self.stages.len() {
            Some(EndReason::Completed)
        } else {
            None
        };
        match end {
            Some(r) => self.finish(r),
            None => {
                self.step = Step::Review {
                    stage,
                    shown_at: now,
                }
            }
        }
    }

    fn finish(&mut self, reason: EndReason) {
        let why = match &reason {
            EndReason::Completed => "not run".to_string(),
            other => format!("not run: {}", other.text()),
        };
        for r in &mut self.results {
            if !r.state.is_terminal() {
                r.state = HostState::Skipped { why: why.clone() };
            }
        }
        self.step = Step::Done(reason);
    }

    /// Whether the stage under review succeeded: its canary (or every host so far, before PROD) finished with exit 0.
    fn review_ok(&self, stage: usize) -> bool {
        let next_is_prod = self
            .stages
            .get(stage + 1)
            .is_some_and(|s| matches!(s.kind, StageKind::ProdCanary | StageKind::ProdRest));
        let ran: Vec<usize> = if next_is_prod {
            self.stages[..=stage]
                .iter()
                .flat_map(|s| s.targets.iter().copied())
                .collect()
        } else {
            self.stages[stage].targets.clone()
        };
        ran.iter().all(|i| self.results[*i].state.is_ok())
    }

    fn any_prod_in_run(&self) -> bool {
        self.stages
            .iter()
            .any(|s| matches!(s.kind, StageKind::ProdCanary | StageKind::ProdRest))
    }

    /// Why Continue is disabled now, if it is. `override_failure` is the separate "continue although the canary failed"
    /// act, available only without PROD targets (B4 d).
    pub fn continue_blocker(
        &self,
        now: Instant,
        stale: usize,
        override_failure: bool,
    ) -> Option<Blocker> {
        let Step::Review { stage, shown_at } = self.step else {
            return Some(Blocker::NotNow);
        };
        if stale > 0 {
            return Some(Blocker::PlanChanged(stale));
        }
        let waited = now.saturating_duration_since(shown_at);
        if waited < DWELL {
            return Some(Blocker::Dwell(DWELL - waited));
        }
        if !self.review_ok(stage) {
            if !override_failure {
                return Some(Blocker::StageFailed);
            }
            if self.any_prod_in_run() {
                return Some(Blocker::OverrideNotAllowed);
            }
        }
        if self.any_prod_in_run() && !self.audit_ok {
            return Some(Blocker::AuditUnavailable);
        }
        None
    }

    /// Advance 3 (and one more per later stage): starts the next stage. Returns its target ids.
    pub fn continue_run(
        &mut self,
        how: Activation,
        now: Instant,
        stale: usize,
        override_failure: bool,
    ) -> Result<Vec<usize>, Blocker> {
        if !how.is_deliberate() {
            return Err(Blocker::NotDeliberate);
        }
        if let Some(b) = self.continue_blocker(now, stale, override_failure) {
            if let Blocker::PlanChanged(n) = b {
                self.finish(EndReason::PlanChanged(n));
            }
            return Err(b);
        }
        let Step::Review { stage, .. } = self.step else {
            return Err(Blocker::NotNow);
        };
        self.advances += 1;
        self.step = Step::Running { stage: stage + 1 };
        Ok(self.stages[stage + 1].targets.clone())
    }

    /// Ends the run from Review (nothing is running): remaining hosts are "not run". While running, the app cancels
    /// the runner and then calls [`Flow::stage_done`] with `cancelled`.
    pub fn end_here(&mut self) {
        if let Step::Review { .. } = self.step {
            self.finish(EndReason::Cancelled);
        }
    }

    /// The stage that the next advance would start (Preview: the first planned one; Review: the next frozen one).
    pub fn next_stage(&self) -> Option<Stage> {
        match self.step {
            Step::Preview => self.planned_stages().into_iter().next(),
            Step::Review { stage, .. } => self.stages.get(stage + 1).cloned(),
            _ => None,
        }
    }

    /// Whether a stage runs on any PROD (or untagged) host.
    pub fn stage_has_prod(&self, s: &Stage) -> bool {
        self.plan.as_ref().is_some_and(|p| {
            s.targets
                .iter()
                .any(|i| p.targets.get(*i).is_some_and(|t| t.env.counts_as_prod()))
        })
    }

    /// The stage just started could not be launched (C6): the run ends, every host not yet terminal is "not run",
    /// and nothing of the stage was sent. Never leaves the flow in Running.
    pub fn abort_stage(&mut self, why: impl Into<String>) {
        if let Step::Running { .. } = self.step {
            self.finish(EndReason::LaunchFailed(why.into()));
        }
    }

    /// The button text for the next advance, naming counts and PROD (B2).
    pub fn advance_label(&self) -> String {
        let p = match &self.plan {
            Some(p) => p,
            None => return "Preview".into(),
        };
        let stage_label = |s: &Stage| {
            let n = s.targets.len();
            let prod = s
                .targets
                .iter()
                .filter(|i| p.targets[**i].env.counts_as_prod())
                .count();
            let hosts = if n == 1 {
                format!("\"{}\"", p.targets[s.targets[0]].name)
            } else {
                format!("{n} hosts")
            };
            let what = match s.kind {
                StageKind::Canary => format!("Run canary on {hosts}"),
                StageKind::ProdCanary => format!("Run PROD canary on {hosts}"),
                StageKind::Rest | StageKind::ProdRest => format!("Run on {hosts}"),
            };
            if prod > 0 && n > 1 {
                format!("{what}, {prod} PROD")
            } else {
                what
            }
        };
        match &self.step {
            Step::Compose | Step::Done(_) => "Preview".into(),
            Step::Preview => self
                .planned_stages()
                .first()
                .map(stage_label)
                .unwrap_or_else(|| "Run".into()),
            Step::Running { .. } => "Running\u{2026}".into(),
            Step::Review { stage, .. } => self
                .stages
                .get(stage + 1)
                .map(stage_label)
                .unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome::{Failure, HostResult};
    use crate::plan::{AuthPlan, Candidate, Endpoint, Env, Resolved};

    fn cand(id: &str, env: Option<&str>) -> Candidate {
        Candidate {
            session_id: id.into(),
            name: id.into(),
            folder: vec![],
            env: Env::from_tag(env),
            resolved: Ok(Resolved {
                endpoint: Endpoint::new(format!("{id}.example"), 22, "u"),
                jumps: vec![],
                auth: AuthPlan::Agent,
                certificates: vec![],
            }),
        }
    }

    fn plan(c: Vec<Candidate>) -> RunPlan {
        RunPlan::build("r1", "uptime", c)
    }

    fn ok() -> HostResult {
        HostResult::new(HostState::Finished {
            exit: Some(0),
            signal: None,
        })
    }

    fn fail() -> HostResult {
        HostResult::new(HostState::Finished {
            exit: Some(1),
            signal: None,
        })
    }

    const CLICK: Activation = Activation::Pointer;
    const CHORD: Activation = Activation::Chord { repeat: false };
    const HELD: Activation = Activation::Chord { repeat: true };

    /// A moment after the Preview dwell.
    fn soon() -> Instant {
        Instant::now() + DWELL
    }

    /// C1: key-downs that the platform reports as fresh (gpui X11: `is_held` always false), arriving at auto-repeat
    /// speed, with or without synthesised key-ups in between, count once.
    #[test]
    fn a_held_chord_counts_once_whatever_the_platform_reports() {
        let t0 = Instant::now();
        let mut g = ChordGuard::default();
        assert!(g.key_down(t0, false), "the first press counts");
        let mut accepted = 0;
        // X11 style: 500 ms initial delay, then a fresh-looking press every 33 ms, each with a synthesised release.
        let mut t = t0 + Duration::from_millis(500);
        for _ in 0..300 {
            g.key_up();
            if g.key_down(t, false) {
                accepted += 1;
            }
            t += Duration::from_millis(33);
        }
        assert_eq!(accepted, 0, "a held chord never advances again");
        // Without key-ups (macOS/Windows style) and with the OS flag set: nothing either.
        let mut g = ChordGuard::default();
        assert!(g.key_down(t0, false));
        assert!(!g.key_down(t0 + Duration::from_secs(5), true));
        assert!(
            !g.key_down(t0 + Duration::from_secs(10), false),
            "no key-up since the last press"
        );
        // Released, then pressed again after the gap: a second deliberate press.
        g.key_up();
        assert!(g.key_down(t0 + Duration::from_secs(12), false));
        // Two quick taps: the second is inside the gap.
        let mut g = ChordGuard::default();
        assert!(g.key_down(t0, false));
        g.key_up();
        assert!(!g.key_down(t0 + Duration::from_millis(200), false));
    }

    /// C2: "Run canary" waits DWELL after the Preview appeared or changed, so a double-click or a double chord on
    /// Preview never runs anything.
    #[test]
    fn preview_has_its_own_dwell_and_changes_restart_it() {
        let mut f = Flow::new();
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        let now = Instant::now();
        assert!(matches!(f.start_blocker(now, 0), Some(Blocker::Dwell(_))));
        assert!(matches!(f.start(CHORD, now, 0), Err(Blocker::Dwell(_))));
        assert_eq!(f.step(), &Step::Preview, "the double press did nothing");
        // A change (canary pick) restarts the dwell.
        std::thread::sleep(Duration::from_millis(5));
        f.set_canary(1).unwrap();
        assert!(matches!(
            f.start_blocker(Instant::now() + DWELL - Duration::from_millis(2), 0),
            Some(Blocker::Dwell(_))
        ));
        assert!(f.start(CLICK, soon(), 0).is_ok());
    }

    /// C3: with more than 10 PROD hosts the typed count drives the Preview: inclusion, stages and the label; any
    /// PROD row can be picked as canary up front; a row change resets the count.
    #[test]
    fn typed_prod_count_drives_the_preview() {
        let mut c: Vec<_> = (0..11)
            .map(|i| cand(&format!("p{i:02}"), Some("prod")))
            .collect();
        c.push(cand("lab", Some("lab")));
        let mut f = Flow::new();
        f.set_audit_ok(true);
        f.preview(plan(c), CLICK).unwrap();
        assert!(!f.uses_ticks());
        assert_eq!(
            f.planned_stages().len(),
            1,
            "only the lab canary before the count"
        );
        for bad in ["", "+11", "11.0", "1 1", "10"] {
            f.set_typed_count(bad);
            assert!(!f.included(0), "{bad:?}");
        }
        f.set_typed_count("11");
        assert!((0..11).all(|i| f.included(i)));
        let kinds: Vec<_> = f.planned_stages().iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                StageKind::Canary,
                StageKind::ProdCanary,
                StageKind::ProdRest
            ]
        );
        f.set_prod_canary(4).unwrap();
        assert_eq!(f.planned_stages()[1].targets, vec![4]);
        f.remove_target(0).unwrap();
        assert_eq!(f.typed_count(), "", "row change resets the count");
        assert!(!f.included(0));

        // All-PROD: the canary can be picked before the count is typed; start needs both.
        let c: Vec<_> = (0..11)
            .map(|i| cand(&format!("p{i:02}"), Some("prod")))
            .collect();
        let mut f = Flow::new();
        f.set_audit_ok(true);
        f.preview(plan(c), CLICK).unwrap();
        f.set_prod_canary(2).unwrap();
        assert_eq!(
            f.start_blocker(soon(), 0),
            Some(Blocker::TypedCountMismatch { expected: 11 })
        );
        f.set_typed_count("11");
        assert_eq!(f.start_blocker(soon(), 0), None);
        assert_eq!(f.start(CLICK, soon(), 0).unwrap(), vec![2]);
    }

    /// C6: a stage that can't launch ends the run; nothing stays Running; a failed audit blocks a PROD stage.
    #[test]
    fn launch_failure_ends_the_run_and_audit_failure_blocks_prod() {
        let mut f = Flow::new();
        f.set_audit_ok(true);
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("p", Some("prod"))]),
            CLICK,
        )
        .unwrap();
        f.toggle_tick(0, CLICK).unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        let t0 = Instant::now();
        run_stage(&mut f, &ids, ok, t0);
        let next = f.next_stage().unwrap();
        assert!(f.stage_has_prod(&next));
        f.set_audit_ok(false); // the stage record could not be written
        assert_eq!(
            f.continue_run(CLICK, t0 + DWELL, 0, false),
            Err(Blocker::AuditUnavailable)
        );
        f.set_audit_ok(true);
        f.continue_run(CLICK, t0 + DWELL, 0, false).unwrap();
        f.abort_stage("engine unavailable");
        assert!(matches!(f.step(), Step::Done(EndReason::LaunchFailed(_))));
        assert!(f.results().iter().all(|r| r.state.is_terminal()));
    }

    fn run_stage(f: &mut Flow, ids: &[usize], r: impl Fn() -> HostResult, now: Instant) {
        for i in ids {
            f.update_host(*i, r());
        }
        f.stage_done(now, false);
    }

    /// UI_SPEC §11: three non-PROD hosts take exactly three advances: preview, canary, continue.
    #[test]
    fn floor_is_three_advances_for_three_lab_hosts() {
        let mut f = Flow::new();
        let t0 = Instant::now();
        f.preview(
            plan(vec![
                cand("a", Some("lab")),
                cand("b", Some("lab")),
                cand("c", Some("lab")),
            ]),
            CLICK,
        )
        .unwrap();
        let first = f.start(CHORD, soon(), 0).unwrap();
        assert_eq!(first.len(), 1, "one canary");
        run_stage(&mut f, &first, ok, t0);
        let rest = f.continue_run(CLICK, t0 + DWELL, 0, false).unwrap();
        assert_eq!(rest.len(), 2);
        run_stage(&mut f, &rest, ok, t0 + DWELL);
        assert_eq!(f.step(), &Step::Done(EndReason::Completed));
        assert_eq!(f.advances, 3);
    }

    /// B4 a, b: Enter, Space and a held chord never advance, in any step.
    #[test]
    fn enter_space_and_held_chord_never_advance() {
        let mut f = Flow::new();
        let p = plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]);
        for how in [Activation::Enter, Activation::Space, HELD] {
            assert_eq!(f.preview(p.clone(), how), Err(Blocker::NotDeliberate));
        }
        f.preview(p, CHORD).unwrap();
        for how in [Activation::Enter, Activation::Space, HELD] {
            assert_eq!(f.start(how, soon(), 0), Err(Blocker::NotDeliberate));
            assert_eq!(f.step(), &Step::Preview);
        }
        let ids = f.start(CHORD, soon(), 0).unwrap();
        let t0 = Instant::now();
        run_stage(&mut f, &ids, ok, t0);
        let later = t0 + Duration::from_secs(5);
        for how in [Activation::Enter, Activation::Space, HELD] {
            assert_eq!(
                f.continue_run(how, later, 0, false),
                Err(Blocker::NotDeliberate)
            );
        }
        assert!(matches!(f.step(), Step::Review { .. }));
        // A held chord can't walk through the steps: one press = one advance, and the dwell stops a fast second one.
        assert!(matches!(
            f.continue_run(CHORD, t0, 0, false),
            Err(Blocker::Dwell(_))
        ));
        assert!(f.continue_run(CHORD, later, 0, false).is_ok());
    }

    /// B4 c, d: Continue only after the dwell; a failed canary disables it; the override only without PROD.
    #[test]
    fn failed_canary_blocks_continue_and_override_is_never_for_prod() {
        let t0 = Instant::now();
        let mut f = Flow::new();
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        run_stage(&mut f, &ids, fail, t0);
        // The default stop rule ends the run on the failed canary.
        assert!(matches!(
            f.step(),
            Step::Done(EndReason::Stopped(StopReason::FirstFailure))
        ));

        // Without the first-failure rule the run waits in Review with Continue disabled.
        let mut f = Flow::new();
        f.options.stop.first_failure = false;
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        run_stage(&mut f, &ids, fail, t0);
        assert_eq!(
            f.continue_blocker(t0 + DWELL, 0, false),
            Some(Blocker::StageFailed)
        );
        assert!(
            f.continue_run(CLICK, t0 + DWELL, 0, true).is_ok(),
            "explicit override, no PROD"
        );

        let mut f = Flow::new();
        f.options.stop.first_failure = false;
        f.set_audit_ok(true);
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("p", Some("prod"))]),
            CLICK,
        )
        .unwrap();
        f.toggle_tick(0, CLICK).unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        run_stage(&mut f, &ids, fail, t0);
        assert_eq!(
            f.continue_blocker(t0 + DWELL, 0, true),
            Some(Blocker::OverrideNotAllowed)
        );
        assert_eq!(
            f.continue_run(CLICK, t0 + DWELL, 0, true),
            Err(Blocker::OverrideNotAllowed)
        );
        // Dwell.
        let mut f = Flow::new();
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        run_stage(&mut f, &ids, ok, t0);
        assert!(matches!(
            f.continue_blocker(t0 + Duration::from_millis(400), 0, false),
            Some(Blocker::Dwell(_))
        ));
        assert_eq!(f.continue_blocker(t0 + DWELL, 0, false), None);
    }

    /// B4 e: an edit after the canary discards it and returns to Compose; editing while running is refused.
    #[test]
    fn any_edit_discards_the_canary_result() {
        let t0 = Instant::now();
        let mut f = Flow::new();
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        assert_eq!(f.edit(), Err(Blocker::NotNow), "no edits while running");
        run_stage(&mut f, &ids, ok, t0);
        f.edit().unwrap();
        assert_eq!(f.step(), &Step::Compose);
        assert!(f.plan().is_none() && f.results().is_empty());
        assert!(f.notice.is_some());
        assert_eq!(
            f.continue_run(CLICK, t0 + DWELL, 0, false),
            Err(Blocker::NotNow)
        );
    }

    /// B2: one tick per PROD host up to 10; unticked PROD hosts are excluded; above 10 the count is typed.
    #[test]
    fn prod_needs_a_tick_per_host_or_the_typed_count() {
        let mut f = Flow::new();
        f.set_audit_ok(true);
        f.preview(
            plan(vec![
                cand("lab1", Some("lab")),
                cand("p1", Some("prod")),
                cand("p2", Some("prod")),
            ]),
            CLICK,
        )
        .unwrap();
        assert!(f.uses_ticks());
        let p1 = f
            .plan()
            .unwrap()
            .targets
            .iter()
            .find(|t| t.name == "p1")
            .unwrap()
            .id;
        assert_eq!(
            f.toggle_tick(p1, CHORD),
            Err(Blocker::NotDeliberate),
            "the run chord never ticks"
        );
        f.toggle_tick(p1, CLICK).unwrap();
        assert_eq!(f.advances, 2);
        let stages = f.planned_stages();
        assert_eq!(
            stages.len(),
            2,
            "lab canary, then the PROD canary (p2 is unticked)"
        );
        assert_eq!(stages[1].kind, StageKind::ProdCanary);
        assert!(f.advance_label().starts_with("Run canary on \"lab1\""));
        let ids = f.start(CLICK, soon(), 0).unwrap();
        let p2 = f
            .plan()
            .unwrap()
            .targets
            .iter()
            .find(|t| t.name == "p2")
            .unwrap()
            .id;
        assert!(matches!(
            f.results()[p2].state,
            HostState::Excluded {
                reason: Exclusion::ProdNotTicked
            }
        ));
        let t0 = Instant::now();
        run_stage(&mut f, &ids, ok, t0);
        assert!(f.advance_label().starts_with("Run PROD canary on \"p1\""));

        // 11 PROD hosts: typed count.
        let many: Vec<_> = (0..11)
            .map(|i| cand(&format!("p{i:02}"), Some("prod")))
            .collect();
        let mut f = Flow::new();
        f.set_audit_ok(true);
        f.preview(plan(many), CLICK).unwrap();
        assert!(!f.uses_ticks());
        assert_eq!(f.toggle_tick(0, CLICK), Err(Blocker::NotNow));
        assert_eq!(
            f.start_blocker(soon(), 0),
            Some(Blocker::TypedCountMismatch { expected: 11 })
        );
        f.set_typed_count("10");
        assert_eq!(
            f.start_blocker(soon(), 0),
            Some(Blocker::TypedCountMismatch { expected: 11 })
        );
        f.set_typed_count("11");
        assert_eq!(
            f.start_blocker(soon(), 0),
            Some(Blocker::PickProdCanary),
            "all-PROD: explicit canary pick"
        );
        f.set_prod_canary(3).unwrap();
        assert_eq!(f.start_blocker(soon(), 0), None);
        let ids = f.start(CLICK, soon(), 0).unwrap();
        assert_eq!(ids, vec![3]);
    }

    /// B3: untagged hosts are PROD for every rule: ticks, the canary skip and the audit requirement.
    #[test]
    fn untagged_hosts_get_the_prod_rules() {
        let mut f = Flow::new();
        f.options.skip_canary = true;
        f.preview(plan(vec![cand("a", Some("lab")), cand("u", None)]), CLICK)
            .unwrap();
        let u = f
            .plan()
            .unwrap()
            .targets
            .iter()
            .find(|t| t.name == "u")
            .unwrap()
            .id;
        assert!(!f.included(u), "untagged needs a tick");
        f.toggle_tick(u, CLICK).unwrap();
        assert_eq!(f.start_blocker(soon(), 0), Some(Blocker::AuditUnavailable));
        f.set_audit_ok(true);
        let stages = f.planned_stages();
        assert_eq!(
            stages[0].kind,
            StageKind::Canary,
            "skip canary ignored with an untagged target"
        );
        assert_eq!(stages[1].kind, StageKind::ProdCanary);
        // With only explicitly non-PROD targets the skip is honoured.
        let mut f = Flow::new();
        f.options.skip_canary = true;
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("stg"))]),
            CLICK,
        )
        .unwrap();
        assert_eq!(
            f.planned_stages(),
            vec![Stage {
                kind: StageKind::Rest,
                targets: vec![0, 1]
            }]
        );
        // Canary choice: never a PROD host for the non-PROD canary.
        let mut f = Flow::new();
        f.preview(plan(vec![cand("a", Some("lab")), cand("u", None)]), CLICK)
            .unwrap();
        assert_eq!(f.set_canary(u), Err(Blocker::NotNow));
    }

    /// Q1 staging: non-PROD canary → rest of non-PROD → PROD canary → rest of PROD, with a Review between each.
    #[test]
    fn stages_go_through_non_prod_before_prod() {
        let mut f = Flow::new();
        f.set_audit_ok(true);
        f.preview(
            plan(vec![
                cand("l1", Some("lab")),
                cand("l2", Some("lab")),
                cand("p1", Some("prod")),
                cand("p2", Some("prod")),
            ]),
            CLICK,
        )
        .unwrap();
        for t in f.plan().unwrap().targets.clone() {
            if t.env.counts_as_prod() {
                f.toggle_tick(t.id, CLICK).unwrap();
            }
        }
        let kinds: Vec<_> = f.planned_stages().iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                StageKind::Canary,
                StageKind::Rest,
                StageKind::ProdCanary,
                StageKind::ProdRest
            ]
        );
        let mut t = Instant::now();
        let mut ids = f.start(CLICK, soon(), 0).unwrap();
        loop {
            run_stage(&mut f, &ids, ok, t);
            t += DWELL;
            match f.continue_run(CLICK, t, 0, false) {
                Ok(next) => ids = next,
                Err(_) => break,
            }
        }
        assert_eq!(f.step(), &Step::Done(EndReason::Completed));
        // preview + 2 ticks + start + 3 continues
        assert_eq!(f.advances, 7);
    }

    /// Before the PROD stages every earlier host must be ok, even with the first-failure rule off.
    #[test]
    fn a_failure_in_the_non_prod_rest_blocks_prod() {
        let mut f = Flow::new();
        f.options.stop.first_failure = false;
        f.set_audit_ok(true);
        f.preview(
            plan(vec![
                cand("l1", Some("lab")),
                cand("l2", Some("lab")),
                cand("p1", Some("prod")),
            ]),
            CLICK,
        )
        .unwrap();
        f.toggle_tick(0, CLICK).unwrap();
        let t0 = Instant::now();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        run_stage(&mut f, &ids, ok, t0);
        let ids = f.continue_run(CLICK, t0 + DWELL, 0, false).unwrap();
        run_stage(&mut f, &ids, fail, t0 + DWELL);
        assert_eq!(
            f.continue_blocker(t0 + DWELL * 3, 0, true),
            Some(Blocker::OverrideNotAllowed)
        );
    }

    /// B1: a stale plan never advances.
    #[test]
    fn a_changed_plan_returns_to_preview_or_ends_the_run() {
        let mut f = Flow::new();
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        assert_eq!(f.start(CLICK, soon(), 1), Err(Blocker::PlanChanged(1)));
        assert_eq!(f.step(), &Step::Compose);
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        let t0 = Instant::now();
        run_stage(&mut f, &ids, ok, t0);
        assert_eq!(
            f.continue_run(CLICK, t0 + DWELL, 2, false),
            Err(Blocker::PlanChanged(2))
        );
        assert_eq!(f.step(), &Step::Done(EndReason::PlanChanged(2)));
        assert!(
            f.results()
                .iter()
                .any(|r| matches!(&r.state, HostState::Skipped { .. }))
        );
    }

    /// B5 always-on rule through the flow, and the stop ends the run with the rest "not run".
    #[test]
    fn auth_failures_stop_the_run() {
        let mut f = Flow::new();
        f.options.stop.first_failure = false;
        f.options.skip_canary = true;
        let c: Vec<_> = (0..6)
            .map(|i| cand(&format!("h{i}"), Some("lab")))
            .collect();
        f.preview(plan(c), CLICK).unwrap();
        let ids = f.start(CLICK, soon(), 0).unwrap();
        let auth = || {
            HostResult::new(HostState::NotStarted {
                failure: Failure::Auth("no".into()),
            })
        };
        assert_eq!(f.update_host(ids[0], auth()), None);
        assert_eq!(f.update_host(ids[1], auth()), None);
        assert_eq!(
            f.update_host(ids[2], auth()),
            Some(StopReason::ConsecutiveAuthFailures(3))
        );
        f.stage_done(Instant::now(), false);
        assert!(matches!(f.step(), Step::Done(EndReason::Stopped(_))));
        assert_eq!(
            f.results()
                .iter()
                .filter(|r| matches!(r.state, HostState::Skipped { .. }))
                .count(),
            3
        );
    }

    #[test]
    fn options_are_bounded_and_rows_can_be_removed() {
        let o = Options {
            concurrency: 99,
            timeout: Duration::from_secs(99_999),
            ..Options::default()
        }
        .bounded();
        assert_eq!((o.concurrency, o.timeout), (MAX_CONCURRENCY, MAX_TIMEOUT));
        let mut f = Flow::new();
        f.preview(
            plan(vec![cand("a", Some("lab")), cand("b", Some("lab"))]),
            CLICK,
        )
        .unwrap();
        f.remove_target(0).unwrap();
        assert_eq!(f.plan().unwrap().targets.len(), 1);
        assert_eq!(f.results().len(), 1);
    }
}
