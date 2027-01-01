//! Run on N hosts (AUTO-002): run one command on many saved SSH hosts, one at a time first.
//!
//! ```text
//! candidates (resolved by the app from saved sessions)
//!   └─ RunPlan::build ── immutable: endpoint, user, jump chain, auth method, environment; deduplicated (B1)
//!        └─ Flow: Compose → Preview → (PROD ticks / typed PROD count) → canary → dwell → Continue → … → Done (B2, B4)
//!             stages: non-PROD canary → rest of non-PROD → PROD canary → rest of PROD (Q1); unset = PROD (B3)
//!             └─ runner::run_stage: one exec channel per host on the built-in engine, bounded, cancellable (B5, B6, B8)
//!                  └─ results: grouped by exact (state, exit, stdout, stderr); TSV/JSON export (B7)
//!                  └─ audit: start record before anything runs, one line per host, end record (B9)
//! ```
//!
//! Everything except [`runner`] is pure and synchronous: no UI, no I/O beyond the audit file, so every rule is unit
//! tested. The app (`apps/desktop/src/run_on_view.rs`) only maps events to these calls and draws the state.
//!
//! Rules this crate enforces whatever the UI does:
//! - the plan never follows later edits of a saved session; the app re-resolves and [`RunPlan::changed_since`]
//!   refuses an advance on a stale plan;
//! - only a pointer click or a fresh (not auto-repeated) chord advances ([`flow::Activation`]); Enter and Space on a
//!   focused run button are inert;
//! - every PROD (or untagged) target needs its own tick, or, above [`flow::PROD_TICK_LIMIT`], the typed PROD count;
//! - a failed canary disables Continue (an explicit override exists only when no target is PROD); Continue waits
//!   [`flow::DWELL`] after a result is shown; any edit discards the canary result;
//! - stop after the first failure (default) and always after [`outcome::AUTH_FAILURE_STOP`] consecutive
//!   authentication failures;
//! - per host: only the method shown at Preview, no prompts, host keys must already be trusted, stdin closed at once,
//!   no agent, X11 or port forwarding, output capped (head and tail kept).

#![forbid(unsafe_code)]

pub mod audit;
pub mod command;
pub mod flow;
pub mod ledger;
pub mod outcome;
pub mod plan;
pub mod results;
pub mod runner;

pub use audit::{AuditLog, AuditWriter};
pub use command::{CommandCheck, check_command};
pub use flow::{Activation, Blocker, ChordGuard, EndReason, Flow, Options, Stage, StageKind, Step};
pub use ledger::{Key, Ledger};
pub use outcome::{
    Failure, HostResult, HostState, Knowledge, Output, StopReason, StopRule, StopTracker,
};
pub use plan::{AuthPlan, Candidate, Endpoint, Env, Exclusion, HopPlan, Resolved, RunPlan, Target};
pub use runner::{ExecSettings, NoSecrets, RunEvent, Secrets, StageHandle, run_stage};
