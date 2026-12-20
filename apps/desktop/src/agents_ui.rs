//! AI agents in the app (MCP-001, ADR-0016, design `MCP_STEP3_UI.md`): the status plate and where the agent service may
//! run. Built only with the `agents` cargo feature.
//!
//! The plate is shown whenever the master switch is on and cannot be hidden (design 7.1). One state at a time, in a
//! fixed priority; words carry the state, colour only repeats it (UI_SPEC §17). Plates stay English in every language,
//! like the other plates; the tooltip says it in the language shown.

use crate::theme::color;
use myxterm_l10n::{tr, trn};

/// Why the agent service does not run in this app at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unavailable {
    /// Demo mode: the sessions are invented ones in a temporary folder.
    Demo,
    /// Portable mode on a read-only folder: no audit log can be written.
    ReadOnly,
    /// MyXterm runs as administrator: a bridge of the normal user must not reach it.
    Elevated,
    /// The Windows endpoint is not built yet.
    Windows,
}

impl Unavailable {
    /// The reason for this run, first match wins.
    pub(crate) fn of(demo: bool, read_only: bool, elevated: bool, windows: bool) -> Option<Self> {
        if demo {
            Some(Self::Demo)
        } else if read_only {
            Some(Self::ReadOnly)
        } else if elevated {
            Some(Self::Elevated)
        } else if windows {
            Some(Self::Windows)
        } else {
            None
        }
    }

    /// For this run of the app.
    pub(crate) fn here(demo: bool) -> Option<Self> {
        Self::of(
            demo,
            myxterm_paths::layout().read_only().is_some(),
            myxterm_elevation::app_elevated(),
            cfg!(windows),
        )
    }

    pub(crate) fn sentence(self) -> &'static str {
        match self {
            Self::Demo => tr!("AI agents are not available in demo mode."),
            Self::ReadOnly => tr!(
                "AI agents need a writable data folder for their audit log; this portable folder is read-only."
            ),
            Self::Elevated => {
                tr!("AI agents are not available while MyXterm runs as administrator.")
            }
            Self::Windows => tr!("AI agents are not available on Windows yet."),
        }
    }
}

/// What the plate says. Variants are in priority order: the first that applies is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlateState {
    Unavailable(Unavailable),
    /// Another MyXterm window of this user serves the agents.
    Elsewhere,
    /// The service could not start (a file it can't read, the audit log); Settings › AI agents says why.
    Failed,
    /// The audit log failed, or the human stopped all agents.
    Stopped,
    Waiting(usize),
    /// Nothing runs until the human reviews and allows this run.
    ReviewNeeded,
    /// A suspended grant or a client paused for a known secret.
    NeedsAttention,
    /// Every client is paused.
    Paused,
    On,
}

/// What the app knows about the agents right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub unavailable: Option<Unavailable>,
    pub elsewhere: bool,
    pub failed: bool,
    pub stopped: bool,
    pub waiting: usize,
    pub allowed_this_run: bool,
    pub needs_attention: bool,
    pub all_paused: bool,
}

impl PlateState {
    pub(crate) fn of(f: &Facts) -> Self {
        if let Some(u) = f.unavailable {
            Self::Unavailable(u)
        } else if f.elsewhere {
            Self::Elsewhere
        } else if f.failed {
            Self::Failed
        } else if f.stopped {
            Self::Stopped
        } else if f.waiting > 0 {
            Self::Waiting(f.waiting)
        } else if !f.allowed_this_run {
            Self::ReviewNeeded
        } else if f.needs_attention {
            Self::NeedsAttention
        } else if f.all_paused {
            Self::Paused
        } else {
            Self::On
        }
    }

    /// The plate text (English in every language, like every plate).
    pub(crate) fn text(self) -> String {
        match self {
            Self::Unavailable(_) => "AGENTS · UNAVAILABLE".into(), // l10n: not-ui plate
            Self::Elsewhere => "AGENTS · OTHER WINDOW".into(),     // l10n: not-ui plate
            Self::Failed => "AGENTS · ERROR".into(),               // l10n: not-ui plate
            Self::Stopped => "AGENTS · STOPPED".into(),            // l10n: not-ui plate
            Self::Waiting(n) => format!("AGENTS · {n} WAITING"),   // l10n: not-ui plate
            Self::ReviewNeeded => "AGENTS · REVIEW NEEDED".into(), // l10n: not-ui plate
            Self::NeedsAttention => "AGENTS · CHECK".into(),       // l10n: not-ui plate
            Self::Paused => "AGENTS · PAUSED".into(),              // l10n: not-ui plate
            Self::On => "AGENTS".into(),                           // l10n: not-ui plate
        }
    }

    /// The plate colour and whether it is filled (filled when the human has something to do).
    pub(crate) fn style(self) -> (u32, bool) {
        match self {
            Self::Unavailable(_) | Self::Elsewhere => (color::TEXT_SECONDARY, false),
            Self::Failed => (color::ERROR, true),
            Self::Stopped => (color::ERROR, true),
            Self::Waiting(_) | Self::ReviewNeeded | Self::NeedsAttention => (color::WARN, true),
            Self::Paused => (color::WARN, false),
            Self::On => (color::LOCAL, false),
        }
    }

    /// The tooltip, in the language shown.
    pub(crate) fn tooltip(self) -> String {
        match self {
            Self::Unavailable(u) => u.sentence().into(),
            Self::Elsewhere => tr!(
                "Another MyXterm window serves the AI agents; turn them off there to serve them from this window."
            )
            .into(),
            Self::Failed => tr!(
                "AI agents could not start: Settings › AI agents says why. Nothing was changed."
            )
            .into(),
            Self::Stopped => tr!(
                "Agents are stopped: nothing is approved or run. Open the Agents page to see why."
            )
            .into(),
            Self::Waiting(n) => trn!(
                n = n,
                one = "{n} agent request is waiting for your approval.",
                other = "{n} agent requests are waiting for your approval."
            ),
            Self::ReviewNeeded => tr!(
                "AI agents are on, but nothing runs until you review what they can reach and allow it for this run."
            )
            .into(),
            Self::NeedsAttention => {
                tr!("A grant is suspended or a client is paused; open the Agents page.").into()
            }
            Self::Paused => tr!("Every agent client is paused.").into(),
            Self::On => tr!(
                "AI agents are on. Every command needs your approval on its card."
            )
            .into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_reason_wins_and_a_normal_run_has_none() {
        assert_eq!(
            Unavailable::of(true, true, true, true),
            Some(Unavailable::Demo)
        );
        assert_eq!(
            Unavailable::of(false, true, true, true),
            Some(Unavailable::ReadOnly)
        );
        assert_eq!(
            Unavailable::of(false, false, true, true),
            Some(Unavailable::Elevated)
        );
        assert_eq!(
            Unavailable::of(false, false, false, true),
            Some(Unavailable::Windows)
        );
        assert_eq!(Unavailable::of(false, false, false, false), None);
    }

    #[test]
    fn the_plate_shows_one_state_in_a_fixed_priority() {
        let all = Facts {
            unavailable: None,
            elsewhere: false,
            failed: false,
            stopped: true,
            waiting: 2,
            allowed_this_run: false,
            needs_attention: true,
            all_paused: true,
        };
        assert_eq!(PlateState::of(&all), PlateState::Stopped);
        let f = Facts {
            stopped: false,
            ..all
        };
        assert_eq!(PlateState::of(&f), PlateState::Waiting(2));
        let f = Facts { waiting: 0, ..f };
        assert_eq!(PlateState::of(&f), PlateState::ReviewNeeded);
        let f = Facts {
            allowed_this_run: true,
            ..f
        };
        assert_eq!(PlateState::of(&f), PlateState::NeedsAttention);
        let f = Facts {
            needs_attention: false,
            ..f
        };
        assert_eq!(PlateState::of(&f), PlateState::Paused);
        let f = Facts {
            all_paused: false,
            ..f
        };
        assert_eq!(PlateState::of(&f), PlateState::On);
        let f = Facts {
            unavailable: Some(Unavailable::Demo),
            ..all
        };
        assert_eq!(
            PlateState::of(&f),
            PlateState::Unavailable(Unavailable::Demo)
        );
    }

    #[test]
    fn words_carry_the_state_and_the_human_has_something_to_do_when_filled() {
        assert_eq!(PlateState::Waiting(3).text(), "AGENTS · 3 WAITING");
        assert_eq!(PlateState::On.text(), "AGENTS");
        for s in [
            PlateState::Waiting(1),
            PlateState::ReviewNeeded,
            PlateState::Stopped,
        ] {
            assert!(s.style().1, "{s:?} is filled");
            assert!(s.text().starts_with("AGENTS · "));
        }
        assert!(!PlateState::On.style().1);
        assert!(PlateState::Waiting(1).tooltip().contains('1'));
    }
}
