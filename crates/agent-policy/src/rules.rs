//! The class rules (design 7.5) and the fixed limits of v1. These are code, not settings: no file, setting or policy
//! can make PROD looser.

use myxterm_sessions::EnvClass;
use std::time::Duration;

/// What a class allows in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassRules {
    /// A grant can include a profile of this class.
    pub grantable: bool,
    /// "Approve this exact command again" windows may be opened.
    pub repeat_window: bool,
    /// Default grant lifetime.
    pub default_lifetime: Duration,
    /// Longest grant lifetime (no "no expiry").
    pub max_lifetime: Duration,
}

const HOUR: u64 = 3600;

/// The rules of `class`. PROD is not grantable in v1 (design 14: v2 preconditions first).
pub const fn rules(class: EnvClass) -> ClassRules {
    match class {
        EnvClass::Prod => ClassRules {
            grantable: false,
            repeat_window: false,
            default_lifetime: Duration::from_secs(HOUR),
            max_lifetime: Duration::from_secs(8 * HOUR),
        },
        EnvClass::Stg => ClassRules {
            grantable: true,
            repeat_window: true,
            default_lifetime: Duration::from_secs(HOUR),
            max_lifetime: Duration::from_secs(7 * 24 * HOUR),
        },
        EnvClass::Lab => ClassRules {
            grantable: true,
            repeat_window: true,
            default_lifetime: Duration::from_secs(8 * HOUR),
            max_lifetime: Duration::from_secs(7 * 24 * HOUR),
        },
    }
}

/// Fixed limits of v1 (design 6.2, 7.6, 7.8, 8.3; review R2-M8, R2-M10, R2-S2, R2-S3). Numbers marked "proposed" in the
/// design stay proposed until the prototypes have measured them.
pub mod limits {
    use std::time::Duration;

    /// Command text, bytes, and lines: a longer command is refused before a card is shown, so the card can always show
    /// every character of it (step-3 review M1).
    pub const COMMAND_MAX: usize = 4 * 1024;
    pub const COMMAND_LINES_MAX: usize = 100;
    pub const TIMEOUT_DEFAULT_S: u32 = 120;
    pub const TIMEOUT_MAX_S: u32 = 600;
    pub const OUTPUT_DEFAULT: usize = 32 * 1024;
    pub const OUTPUT_MIN: usize = 1024;
    pub const OUTPUT_MAX: usize = 1024 * 1024;
    pub const WAIT_DEFAULT_S: u32 = 25;
    pub const WAIT_MAX_S: u32 = 55;
    /// The agent's unverified `reason`, characters.
    pub const REASON_MAX: usize = 200;
    /// The agent's unverified `expected`, characters.
    pub const EXPECTED_MAX: usize = 200;
    pub const FILTER_MAX: usize = 100;
    pub const LIST_DEFAULT: usize = 100;
    pub const LIST_MAX: usize = 500;

    /// Requests of one client waiting for approval; more fail with `busy`.
    pub const QUEUE_PER_CLIENT: usize = 5;
    /// Commands running at once per bridge connection.
    pub const RUNNING_PER_CONNECTION: usize = 1;
    /// Bridge connections in total and per client.
    pub const BRIDGES_TOTAL: usize = 16;
    pub const BRIDGES_PER_CLIENT: usize = 4;
    /// Finished results kept for `command_status`, per client, and how long after the first fetch.
    pub const RESULTS_KEPT: usize = 8;
    pub const RESULT_KEEP_AFTER_FETCH: Duration = Duration::from_secs(5 * 60);

    /// A client whose agent withdraws more than this many cards the human was looking at within
    /// [`WITHDRAWAL_WINDOW`] is paused (step-3 review M3).
    pub const WITHDRAWALS_SEEN_MAX: usize = 3;
    pub const WITHDRAWAL_WINDOW: Duration = Duration::from_secs(10 * 60);

    /// How long an approval card waits before the request expires.
    pub const APPROVAL_WAIT: Duration = Duration::from_secs(10 * 60);
    /// An idle agent connection is closed after this.
    pub const CONNECTION_IDLE: Duration = Duration::from_secs(10 * 60);
    /// Connection attempts per client and profile (proposed).
    pub const CONNECT_INTERVAL: Duration = Duration::from_secs(30);
    /// Requests per client per minute (proposed), ahead of the audit write.
    pub const REQUESTS_PER_MINUTE: u32 = 30;

    /// Arming delay of a card, and the longer one under the velocity brake.
    pub const ARMING: Duration = Duration::from_millis(600);
    pub const ARMING_BRAKED: Duration = Duration::from_secs(2);
    /// Velocity brake: more than this many approvals inside the window (proposed).
    pub const VELOCITY_APPROVALS: usize = 10;
    pub const VELOCITY_WINDOW: Duration = Duration::from_secs(5 * 60);
    /// Rejection pause: this many rejections inside the window pause the client.
    pub const REJECTIONS_TO_PAUSE: usize = 5;
    pub const REJECTION_WINDOW: Duration = Duration::from_secs(10 * 60);

    /// The largest script file MyXterm reads to check: what is hashed is what the card can show (MCP_SCRIPT_FILES 5).
    pub const SCRIPT_MAX: usize = 256 * 1024;
    /// Opening SFTP and reading the file, in all.
    pub const SCRIPT_READ: Duration = Duration::from_secs(10);
    /// "Check the file" clicks per client inside [`CHECK_WINDOW`]: each one signs in to the host.
    pub const CHECKS_MAX: usize = 10;
    pub const CHECK_WINDOW: Duration = Duration::from_secs(5 * 60);
    /// Files remembered for "same content as at 14:02".
    pub const SCRIPTS_REMEMBERED: usize = 256;

    /// Exact-repeat window: runs and lengths offered.
    pub const REPEAT_RUNS: u32 = 20;
    pub const REPEAT_WINDOWS: [Duration; 3] = [
        Duration::from_secs(5 * 60),
        Duration::from_secs(15 * 60),
        Duration::from_secs(60 * 60),
    ];

    /// OS notifications per client per minute.
    pub const NOTIFY_INTERVAL: Duration = Duration::from_secs(60);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prod_is_closed_in_v1_and_never_looser_than_others() {
        let p = rules(EnvClass::Prod);
        assert!(!p.grantable);
        assert!(!p.repeat_window);
        assert!(p.max_lifetime <= Duration::from_secs(8 * HOUR));
        for c in [EnvClass::Lab, EnvClass::Stg] {
            let r = rules(c);
            assert!(r.grantable && r.repeat_window);
            assert!(r.default_lifetime <= r.max_lifetime);
        }
        assert_eq!(
            rules(EnvClass::Stg).default_lifetime,
            Duration::from_secs(HOUR)
        );
        assert_eq!(
            rules(EnvClass::Lab).default_lifetime,
            Duration::from_secs(8 * HOUR)
        );
    }
}
