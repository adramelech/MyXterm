//! When the open vault file locks by itself (VAULT-003). The rule only; the app has the one timer, the person's last input and
//! the system's word that it goes to sleep.

use std::time::Duration;

/// The person's choice, or what a policy leaves of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoLock {
    /// After so long without a key or a click in MyXterm; `None`: never.
    pub idle: Option<Duration>,
    /// Before the computer sleeps.
    pub sleep: bool,
}

impl Default for AutoLock {
    fn default() -> AutoLock {
        AutoLock {
            idle: Some(Duration::from_secs(15 * 60)),
            sleep: true,
        }
    }
}

/// What the timer does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Lock,
    /// Nothing before this time has passed: the one timer sleeps that long and asks again.
    In(Duration),
    /// No timer at all.
    Never,
}

impl AutoLock {
    /// `idle_for`: the time since the last input. Input during the wait needs no new timer, only a new question at its end.
    pub fn next(&self, idle_for: Duration) -> Next {
        match self.idle {
            None => Next::Never,
            Some(after) if idle_for >= after => Next::Lock,
            Some(after) => Next::In(after - idle_for),
        }
    }

    /// With a policy's longest time: a longer one, or none, becomes that.
    pub fn at_most(self, longest: Duration) -> AutoLock {
        AutoLock {
            idle: Some(self.idle.map_or(longest, |own| own.min(longest))),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    /// REG-038: one wait per period, however much is typed in between.
    #[test]
    fn the_timer_wakes_once_and_waits_for_the_rest() {
        let lock = AutoLock::default();
        assert_eq!(lock.next(Duration::ZERO), Next::In(15 * MIN));
        // It woke after 15 minutes; the last key was 4 minutes ago.
        assert_eq!(lock.next(4 * MIN), Next::In(11 * MIN));
        assert_eq!(lock.next(15 * MIN), Next::Lock);
        assert_eq!(lock.next(600 * MIN), Next::Lock);
        let never = AutoLock { idle: None, ..lock };
        assert_eq!(never.next(600 * MIN), Next::Never);
    }

    #[test]
    fn a_policy_only_shortens() {
        let own = |m: Option<u32>| AutoLock {
            idle: m.map(|m| m * MIN),
            sleep: false,
        };
        assert_eq!(own(Some(5)).at_most(10 * MIN), own(Some(5)));
        assert_eq!(own(Some(30)).at_most(10 * MIN), own(Some(10)));
        assert_eq!(own(None).at_most(10 * MIN), own(Some(10)));
    }
}
