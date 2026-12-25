//! When each saved session was last used and how it went (SESS-112). A session's id, two times and one word: no host,
//! no user, no server text. Kept on this computer only, beside the sessions file and never in it, so shared or synced
//! sessions don't carry it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// As many sessions as are kept; the oldest go first.
pub const MAX: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// Opened, and this kind of session doesn't tell whether it came up (e.g. the system's ssh).
    Opened,
    Connected,
    /// Stopped at the server's key or certificate.
    HostKey,
    SignIn,
    /// It never reached a server.
    Unreachable,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    /// Unix seconds.
    pub at: u64,
    pub how: Outcome,
    /// The last time it really connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connections {
    #[serde(default)]
    sessions: BTreeMap<String, Last>,
}

impl Connections {
    /// An unreadable text is an empty list: nothing depends on it.
    pub fn parse(text: &str) -> Connections {
        toml::from_str(text).unwrap_or_default()
    }

    pub fn to_text(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<&Last> {
        self.sessions.get(id)
    }

    pub fn note(&mut self, id: &str, at: u64, how: Outcome) {
        let before = self.sessions.get(id).and_then(|l| l.connected);
        let connected = if how == Outcome::Connected {
            Some(at)
        } else {
            before
        };
        self.sessions
            .insert(id.to_owned(), Last { at, how, connected });
    }

    /// Takes what another window of the program wrote since: the newer record of each session stays.
    pub fn merge(&mut self, other: Connections) {
        for (id, theirs) in other.sessions {
            let ours = self.sessions.entry(id).or_insert(theirs);
            let connected = ours.connected.max(theirs.connected);
            if theirs.at > ours.at {
                *ours = theirs;
            }
            ours.connected = connected;
        }
    }

    /// Drops sessions `keep` doesn't know, then the oldest beyond [`MAX`].
    pub fn prune(&mut self, keep: impl Fn(&str) -> bool) {
        self.sessions.retain(|id, _| keep(id));
        if self.sessions.len() > MAX {
            let mut times: Vec<u64> = self.sessions.values().map(|l| l.at).collect();
            times.sort_unstable_by(|a, b| b.cmp(a));
            let oldest = times[MAX - 1];
            let mut spare = self.sessions.values().filter(|l| l.at >= oldest).count() - MAX;
            self.sessions.retain(|_, l| {
                let tie = l.at == oldest && spare > 0;
                spare -= usize::from(tie);
                l.at >= oldest && !tie
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_keeps_the_last_good_time() {
        let mut c = Connections::default();
        c.note("a", 10, Outcome::Opened);
        assert_eq!(c.get("a").expect("a").connected, None);
        c.note("a", 11, Outcome::Connected);
        c.note("a", 20, Outcome::Unreachable);
        let l = *c.get("a").expect("a");
        assert_eq!(
            (l.at, l.how, l.connected),
            (20, Outcome::Unreachable, Some(11))
        );
        assert_eq!(Connections::parse(&c.to_text()), c);
        assert_eq!(Connections::parse("not = [toml"), Connections::default());
    }

    #[test]
    fn two_windows_keep_the_newer_record_of_each_session() {
        let (mut a, mut b) = (Connections::default(), Connections::default());
        a.note("x", 10, Outcome::Connected);
        a.note("y", 30, Outcome::SignIn);
        b.note("x", 20, Outcome::HostKey);
        b.note("y", 25, Outcome::Connected);
        b.note("z", 1, Outcome::Opened);
        a.merge(b);
        let get = |id: &str| a.get(id).map(|l| (l.at, l.how, l.connected));
        assert_eq!(get("x"), Some((20, Outcome::HostKey, Some(10))));
        assert_eq!(get("y"), Some((30, Outcome::SignIn, Some(25))));
        assert_eq!(get("z"), Some((1, Outcome::Opened, None)));
    }

    #[test]
    fn the_list_is_bounded() {
        let mut c = Connections::default();
        for i in 0..MAX as u64 + 5 {
            // Many at the same second.
            c.note(&format!("s{i}"), i / 100, Outcome::Opened);
        }
        c.note("gone", u64::MAX / 2, Outcome::Opened);
        c.prune(|id| id != "gone");
        assert_eq!(c.sessions.len(), MAX);
        assert!(c.get("gone").is_none());
        assert!(c.get(&format!("s{}", MAX + 4)).is_some(), "the newest stay");
    }
}
