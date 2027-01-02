//! When the port of a sign-in closes. Pure: the caller gives the time.

use std::time::{Duration, Instant, SystemTime};

/// How long what may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// From the press to the end, whatever is open then.
    pub most: Duration,
    /// From the end of a used connection to the end, when no other one comes.
    pub after_use: Duration,
    /// A browser that connects and says nothing.
    pub silent: Duration,
    /// The server's answer to a new stream.
    pub open: Duration,
    /// Connections at a time.
    pub connections: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            most: Duration::from_secs(300),
            after_use: Duration::from_secs(10),
            silent: Duration::from_secs(10),
            open: Duration::from_secs(15),
            connections: 8,
        }
    }
}

/// Why it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The browser came and got its answer.
    Used,
    /// It was used, and now nobody answers on the server any more: the command has what it waited for.
    Gone,
    Time,
    /// The connection to the server has ended.
    Connection,
}

#[derive(Debug)]
pub(crate) struct Life {
    limits: Limits,
    /// Whether it ends after use. An address on the server itself doesn't: its first answer may lead to a page where the
    /// sign-in takes minutes (review M3).
    ends_used: bool,
    since: Instant,
    /// Beside `since`, which stands still while the computer sleeps.
    wall: SystemTime,
    /// The end of the last connection that carried bytes both ways.
    used: Option<Instant>,
}

impl Life {
    pub fn new(limits: Limits, ends_used: bool, now: Instant, wall: SystemTime) -> Life {
        Life {
            limits,
            ends_used,
            since: now,
            wall,
            used: None,
        }
    }

    pub fn carried(&mut self, now: Instant) {
        self.used = Some(now);
    }

    /// Nobody answered on the server. `Some`: that is the end.
    pub fn refused(&self) -> Option<End> {
        self.used.map(|_| End::Gone)
    }

    /// Whether it is over. `busy`: a browser's request is on its way.
    pub fn over(&self, now: Instant, wall: SystemTime, busy: bool) -> Option<End> {
        // A clock that was set back by a little is no reason: the steady one goes on. Sleep only moves it forward.
        let by_wall = wall.duration_since(self.wall);
        if now.duration_since(self.since) >= self.limits.most
            || by_wall.is_ok_and(|d| d >= self.limits.most)
        {
            return Some(End::Time);
        }
        let used = self.used.filter(|_| self.ends_used && !busy)?;
        (now.duration_since(used) >= self.limits.after_use).then_some(End::Used)
    }

    /// How long until [`Life::over`] may say something else.
    pub fn wait(&self, now: Instant, busy: bool) -> Duration {
        let end = self.since + self.limits.most;
        let used = (self.used)
            .filter(|_| self.ends_used && !busy)
            .map(|u| u + self.limits.after_use);
        used.map_or(end, |u| u.min(end))
            .saturating_duration_since(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn life(ends_used: bool) -> (Life, Instant, SystemTime) {
        let (now, wall) = (Instant::now(), SystemTime::UNIX_EPOCH + S * 1_000_000);
        (
            Life::new(Limits::default(), ends_used, now, wall),
            now,
            wall,
        )
    }

    #[test]
    fn five_minutes_are_the_end_whatever_is_open() {
        let (l, t, w) = life(true);
        assert_eq!(l.over(t + S * 299, w + S * 299, true), None);
        assert_eq!(l.over(t + S * 300, w + S * 300, true), Some(End::Time));
        assert_eq!(l.wait(t + S * 100, true), S * 200);
    }

    #[test]
    fn sleep_counts() {
        let (l, t, w) = life(true);
        // An hour under a closed lid: the steady clock stood still.
        assert_eq!(l.over(t + S, w + S * 3600, false), Some(End::Time));
    }

    #[test]
    fn a_clock_that_is_set_right_ends_nothing() {
        let (l, t, w) = life(true);
        let back = w - Duration::from_millis(20);
        assert_eq!(l.over(t + S, back, false), None);
        assert_eq!(l.over(t + S * 300, back, false), Some(End::Time));
    }

    #[test]
    fn a_redirect_ends_ten_seconds_after_its_last_use() {
        let (mut l, t, w) = life(true);
        assert_eq!(l.over(t + S * 60, w + S * 60, false), None, "not used yet");
        l.carried(t + S * 60);
        assert_eq!(l.wait(t + S * 60, false), S * 10);
        assert_eq!(l.over(t + S * 69, w + S * 69, false), None);
        assert_eq!(
            l.over(t + S * 75, w + S * 75, true),
            None,
            "one is on its way"
        );
        l.carried(t + S * 76);
        assert_eq!(l.over(t + S * 85, w + S * 85, false), None);
        assert_eq!(l.over(t + S * 86, w + S * 86, false), Some(End::Used));
    }

    #[test]
    fn an_address_on_the_server_has_no_end_after_use() {
        let (mut l, t, w) = life(false);
        l.carried(t + S);
        assert_eq!(l.over(t + S * 200, w + S * 200, false), None);
        assert_eq!(l.wait(t + S, false), S * 299);
        assert_eq!(l.over(t + S * 300, w + S * 300, false), Some(End::Time));
    }

    #[test]
    fn nobody_there_after_use_is_the_end() {
        let (mut l, t, _) = life(false);
        assert_eq!(l.refused(), None, "the command may still be starting");
        l.carried(t);
        assert_eq!(l.refused(), Some(End::Gone));
    }
}
