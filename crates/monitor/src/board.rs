//! The board of many hosts (MON-002): which host is connected to when, what is remembered of each, and which figures
//! get the quiet mark. No I/O and no clock of its own: the caller says what time it is (counted from any start).

use crate::brief::Brief;
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::time::Duration;

/// Hosts on one board.
pub const MAX_HOSTS: usize = 100;
/// How far a host's line goes back.
pub const MINUTES: usize = 180;
/// Sign-ins under way at a time.
pub const AT_ONCE: usize = 8;
/// After this many refused sign-ins in a row no further one is tried by itself: a wrong saved password must not lock
/// an account that many hosts share. The same number as for Run on hosts.
pub const REFUSED_STOP: usize = 3;
/// The CPUs are marked when they were over the limit for this long; memory and disks at once.
pub const CPU_FOR: Duration = Duration::from_secs(60);
/// A mark goes when the figure is this many percent under its limit, so that it doesn't flicker.
const UNDER: f32 = 0.05;

// ------------------------------------------------------------------------------------------------ the line

/// The highest figures of one minute; `None`: not known.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Moment {
    /// 0 to 1.
    pub cpu: Option<f32>,
    pub memory: Option<f32>,
    /// Received and sent together, bytes per second.
    pub net: Option<f64>,
}

impl Moment {
    fn of(b: &Brief) -> Moment {
        Moment {
            cpu: b.cpu,
            memory: memory(b),
            net: b.net.map(|(down, up)| down + up),
        }
    }

    fn highest(self, o: Moment) -> Moment {
        fn max<T: PartialOrd>(a: Option<T>, b: Option<T>) -> Option<T> {
            match (a, b) {
                (Some(a), Some(b)) => Some(if b > a { b } else { a }),
                (a, b) => a.or(b),
            }
        }
        Moment {
            cpu: max(self.cpu, o.cpu),
            memory: max(self.memory, o.memory),
            net: max(self.net, o.net),
        }
    }
}

/// The share of memory in use, 0 to 1.
pub fn memory(b: &Brief) -> Option<f32> {
    let m = b.memory.filter(|m| m.total > 0)?;
    Some((m.used as f64 / m.total as f64) as f32)
}

/// The share of the fullest disk, 0 to 1.
pub fn disk(b: &Brief) -> Option<f32> {
    b.disk.as_ref().map(|d| f32::from(d.percent) / 100.0)
}

/// The last [`MINUTES`] minutes of one host, a moment for each. Never longer, and never written to disk.
#[derive(Debug, Clone, Default)]
pub struct Trail {
    /// The minute of the newest moment.
    last: u64,
    /// Oldest first; `None`: nothing was asked in that minute.
    moments: VecDeque<Option<Moment>>,
}

fn minute(at: Duration) -> u64 {
    at.as_secs() / 60
}

impl Trail {
    pub fn add(&mut self, at: Duration, b: &Brief) {
        let (now, m) = (minute(at), Moment::of(b));
        match self.moments.back_mut() {
            Some(back) if now <= self.last => *back = Some(back.unwrap_or_default().highest(m)),
            Some(_) => {
                let gap = usize::try_from(now - self.last - 1).unwrap_or(MINUTES);
                (self.moments).extend(std::iter::repeat_n(None, gap.min(MINUTES)));
                self.moments.push_back(Some(m));
                self.last = now;
            }
            None => {
                self.moments.push_back(Some(m));
                self.last = now;
            }
        }
        let over = self.moments.len().saturating_sub(MINUTES);
        self.moments.drain(..over);
    }

    /// The moments up to `now`, newest last, with a gap where nothing was asked; at most [`MINUTES`].
    pub fn until(&self, now: Duration) -> Vec<Option<Moment>> {
        if self.moments.is_empty() {
            return Vec::new();
        }
        let since = minute(now).saturating_sub(self.last);
        let since = usize::try_from(since).unwrap_or(MINUTES).min(MINUTES);
        let mut v: Vec<_> = self.moments.iter().copied().collect();
        v.extend(std::iter::repeat_n(None, since));
        let over = v.len().saturating_sub(MINUTES);
        v.drain(..over);
        v
    }
}

// ------------------------------------------------------------------------------------------------ the mark

/// From how many percent on a figure is marked; 0: never.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    pub cpu: u8,
    pub memory: u8,
    pub disk: u8,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            cpu: 90,
            memory: 90,
            disk: 90,
        }
    }
}

/// The limits to choose from.
pub const LEVELS: [u8; 5] = [0, 70, 80, 90, 95];

impl Thresholds {
    /// What a settings file may hold: anything that can't be chosen is the usual limit.
    pub fn checked(self) -> Thresholds {
        let usual = Thresholds::default();
        let one = |v: u8, usual: u8| if LEVELS.contains(&v) { v } else { usual };
        Thresholds {
            cpu: one(self.cpu, usual.cpu),
            memory: one(self.memory, usual.memory),
            disk: one(self.disk, usual.disk),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    Cpu,
    Memory,
    Disk,
}

/// Which figures of one host are over their limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Alarm {
    /// Since when the CPUs are.
    cpu_since: Option<Duration>,
    cpu: bool,
    memory: bool,
    disk: bool,
}

/// Whether `v` is over `limit` percent, when it was (`on`) or wasn't before.
fn over(on: bool, v: Option<f32>, limit: u8) -> bool {
    let limit_share = f32::from(limit) / 100.0;
    match v {
        Some(v) if limit > 0 && v.is_finite() => {
            v >= if on { limit_share - UNDER } else { limit_share }
        }
        _ => false,
    }
}

impl Alarm {
    pub fn feed(&mut self, at: Duration, b: &Brief, t: &Thresholds) {
        self.memory = over(self.memory, memory(b), t.memory);
        self.disk = over(self.disk, disk(b), t.disk);
        if over(self.cpu, b.cpu, t.cpu) {
            let since = *self.cpu_since.get_or_insert(at);
            self.cpu |= at.saturating_sub(since) >= CPU_FOR;
        } else {
            (self.cpu, self.cpu_since) = (false, None);
        }
    }

    pub fn is(&self, what: Over) -> bool {
        match what {
            Over::Cpu => self.cpu,
            Over::Memory => self.memory,
            Over::Disk => self.disk,
        }
    }

    pub fn any(&self) -> bool {
        self.cpu || self.memory || self.disk
    }
}

// ------------------------------------------------------------------------------------------------ the order

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Column {
    #[default]
    Name,
    Cpu,
    Memory,
    Disk,
    Net,
}

/// The rows' order: names from a to z, figures from the highest to the lowest, those that aren't known last.
pub fn order(rows: &[(String, Option<&Brief>)], by: Column) -> Vec<usize> {
    let figure = |i: usize| -> Option<f64> {
        let b = rows[i].1?;
        match by {
            Column::Name => None,
            Column::Cpu => b.cpu.map(f64::from),
            Column::Memory => memory(b).map(f64::from),
            Column::Disk => disk(b).map(f64::from),
            Column::Net => b.net.map(|(down, up)| down + up),
        }
    };
    let mut v: Vec<usize> = (0..rows.len()).collect();
    v.sort_by(|&a, &b| {
        let highest = match (figure(a), figure(b)) {
            (Some(a), Some(b)) => b.total_cmp(&a),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        highest.then_with(|| rows[a].0.to_lowercase().cmp(&rows[b].0.to_lowercase()))
    });
    v
}

// ------------------------------------------------------------------------------------------------ who is asked when

/// Why a host isn't connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// It can't be reached, or stopped answering: tried again by itself, less and less often.
    Network,
    /// It refused the sign-in: never tried again without a press.
    SignIn,
    /// Somebody has to answer something in a tab first: a password, a new host key. No sign-in was refused.
    Person,
    /// It would be the same the next time: its key, another system, a session that says no.
    Final,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    Waiting,
    /// `password`: a saved password is sent, so a refusal counts at an account.
    Connecting {
        password: bool,
    },
    Up,
    /// Tried again at this time.
    Later(Duration),
    Stopped,
}

#[derive(Debug, Clone)]
struct Host {
    id: String,
    at: At,
    /// Failures of the network since it last answered.
    failed: u32,
}

/// The hosts of the board and whose turn it is.
#[derive(Debug, Clone, Default)]
pub struct Roll {
    hosts: Vec<Host>,
    /// Refused sign-ins in a row, over all hosts.
    refused: usize,
}

/// From half a minute to ten minutes.
fn pause(failed: u32) -> Duration {
    Duration::from_secs((30u64 << failed.saturating_sub(1).min(5)).min(600))
}

impl Roll {
    /// The hosts are these from now on. What is known of those that stay is kept. Each once, at most [`MAX_HOSTS`].
    pub fn set(&mut self, ids: &[String]) {
        let mut old = std::mem::take(&mut self.hosts);
        for id in ids {
            if self.hosts.len() == MAX_HOSTS || self.hosts.iter().any(|h| h.id == *id) {
                continue;
            }
            let known = old.iter().position(|h| h.id == *id);
            self.hosts
                .push(known.map(|i| old.swap_remove(i)).unwrap_or(Host {
                    id: id.clone(),
                    at: At::Waiting,
                    failed: 0,
                }));
        }
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.hosts.iter().map(|h| h.id.as_str())
    }

    pub fn at(&self, id: &str) -> Option<At> {
        self.hosts.iter().find(|h| h.id == id).map(|h| h.at)
    }

    fn host(&mut self, id: &str) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|h| h.id == id)
    }

    /// The hosts to connect to now; they count as connecting from here on. `password` says whether a saved password
    /// would be sent to one: with refused ones in mind, only a few of those are under way at a time, and none of the
    /// others waits for them.
    pub fn next(&mut self, now: Duration, password: impl Fn(&str) -> bool) -> Vec<String> {
        let count = |hosts: &[Host], what: fn(&At) -> bool| -> usize {
            hosts.iter().filter(|h| what(&h.at)).count()
        };
        let mut all = count(&self.hosts, |a| matches!(a, At::Connecting { .. }));
        let mut risky = count(&self.hosts, |a| {
            matches!(a, At::Connecting { password: true })
        });
        let mut go = Vec::new();
        for h in &mut self.hosts {
            if matches!(h.at, At::Later(t) if t <= now) {
                h.at = At::Waiting;
            }
            if h.at != At::Waiting || all >= AT_ONCE {
                continue;
            }
            let password = password(&h.id);
            if password && self.refused + risky >= REFUSED_STOP {
                continue;
            }
            h.at = At::Connecting { password };
            all += 1;
            risky += usize::from(password);
            go.push(h.id.clone());
        }
        go
    }

    pub fn up(&mut self, id: &str) {
        let signed_in = self.host(id).is_some_and(|h| {
            let password = h.at == At::Connecting { password: true };
            h.at = At::Up;
            password
        });
        if signed_in {
            self.refused = 0;
        }
    }

    /// It sent figures: what failed before no longer counts.
    pub fn answered(&mut self, id: &str) {
        if let Some(h) = self.host(id) {
            h.failed = 0;
        }
    }

    pub fn failed(&mut self, id: &str, why: Fault, now: Duration) {
        let Some(h) = self.host(id) else { return };
        let password = h.at == At::Connecting { password: true };
        match why {
            Fault::Network => {
                h.failed = h.failed.saturating_add(1);
                h.at = At::Later(now + pause(h.failed));
            }
            Fault::SignIn | Fault::Person | Fault::Final => h.at = At::Stopped,
        }
        if why == Fault::SignIn && password {
            self.refused += 1;
        }
    }

    /// Somebody pressed "Try again" for one host, or for all that aren't connected.
    pub fn retry(&mut self, id: Option<&str>) {
        self.refused = 0;
        for h in &mut self.hosts {
            let this = id.is_none_or(|id| id == h.id);
            if this && matches!(h.at, At::Later(_) | At::Stopped) {
                (h.at, h.failed) = (At::Waiting, 0);
            }
        }
    }

    /// One host is asked anew: its session leads somewhere else now, or a tab has a connection to it.
    pub fn again(&mut self, id: &str) {
        if let Some(h) = self.host(id) {
            (h.at, h.failed) = (At::Waiting, 0);
        }
    }

    /// Nobody looks at the board: nothing is connected. What was refused or can't work isn't tried by the next look.
    pub fn park(&mut self) {
        for h in &mut self.hosts {
            if h.at != At::Stopped {
                (h.at, h.failed) = (At::Waiting, 0);
            }
        }
    }

    /// When the next one is due.
    pub fn due(&self) -> Option<Duration> {
        let later = self.hosts.iter().filter_map(|h| match h.at {
            At::Later(t) => Some(t),
            _ => None,
        });
        later.min()
    }

    /// Hosts wait although nothing is under way: too many sign-ins in a row were refused.
    pub fn held(&self) -> bool {
        self.refused >= REFUSED_STOP && self.hosts.iter().any(|h| h.at == At::Waiting)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{Memory, Mount};

    const S: Duration = Duration::from_secs(1);

    fn brief(cpu: f32, used: u64, disk: u8) -> Brief {
        Brief {
            cpu: Some(cpu),
            memory: Some(Memory {
                total: 100,
                used,
                ..Memory::default()
            }),
            disk: Some(Mount {
                source: "/dev/x".into(),
                path: "/".into(),
                total: 100,
                used: disk.into(),
                percent: disk,
            }),
            net: Some((1.0, 2.0)),
            ..Brief::default()
        }
    }

    #[test]
    fn a_line_has_one_moment_a_minute_and_an_end() {
        let mut t = Trail::default();
        assert!(t.until(S * 600).is_empty());
        t.add(S * 5, &brief(0.2, 10, 1));
        t.add(S * 50, &brief(0.7, 5, 1));
        t.add(S * 59, &brief(0.1, 5, 1));
        let v = t.until(S * 59);
        assert_eq!(v.len(), 1);
        let m = v[0].expect("moment");
        assert_eq!(
            (m.cpu, m.memory, m.net),
            (Some(0.7), Some(0.1), Some(3.0)),
            "the highest of the minute"
        );
        // Three minutes unseen.
        t.add(S * 240, &brief(0.3, 5, 1));
        let there: Vec<bool> = t.until(S * 300).iter().map(Option::is_some).collect();
        assert_eq!(there, [true, false, false, false, true, false]);
        // Days unseen: no memory for them.
        t.add(S * 60 * 60 * 24 * 365, &brief(0.3, 5, 1));
        assert_eq!(t.until(S * 60 * 60 * 24 * 365).len(), MINUTES);
        assert_eq!(t.moments.len(), MINUTES);
        for i in 0..1000 {
            t.add(S * (60 * 60 * 24 * 365 + 60 * i), &brief(0.1, 5, 1));
        }
        assert_eq!(t.moments.len(), MINUTES);
        // A clock that goes back changes the newest one only.
        t.add(Duration::ZERO, &brief(0.9, 5, 1));
        assert_eq!(t.moments.len(), MINUTES);
        assert_eq!(
            t.moments.back().copied().flatten().expect("last").cpu,
            Some(0.9)
        );
        assert_eq!(t.until(Duration::MAX).len(), MINUTES);
    }

    #[test]
    fn a_mark_needs_a_reason_and_does_not_flicker() {
        let t = Thresholds::default();
        let mut a = Alarm::default();
        a.feed(S, &brief(0.95, 10, 10), &t);
        assert!(!a.any(), "a busy second is no reason");
        a.feed(S * 40, &brief(0.95, 10, 10), &t);
        a.feed(S * 61, &brief(0.95, 10, 10), &t);
        assert!(a.is(Over::Cpu) && !a.is(Over::Memory));
        a.feed(S * 70, &brief(0.86, 10, 10), &t);
        assert!(a.is(Over::Cpu), "just under the limit");
        a.feed(S * 80, &brief(0.84, 90, 90), &t);
        assert!(!a.is(Over::Cpu) && a.is(Over::Memory) && a.is(Over::Disk));
        a.feed(S * 90, &brief(0.95, 86, 84), &t);
        assert!(a.is(Over::Memory) && !a.is(Over::Disk) && !a.is(Over::Cpu));
        // Not known: no mark.
        a.feed(S * 200, &Brief::default(), &t);
        assert!(!a.any());
        // Off, and what a file may say.
        let off = Thresholds {
            cpu: 0,
            memory: 0,
            disk: 0,
        };
        let mut a = Alarm::default();
        a.feed(S, &brief(1.0, 100, 100), &off);
        a.feed(S * 100, &brief(f32::NAN, 100, 100), &off);
        assert!(!a.any());
        let odd = Thresholds {
            cpu: 1,
            memory: 255,
            disk: 80,
        };
        assert_eq!(
            odd.checked(),
            Thresholds {
                cpu: 90,
                memory: 90,
                disk: 80
            }
        );
    }

    #[test]
    fn rows_by_name_or_by_the_highest_figure() {
        let (a, b, d) = (brief(0.1, 50, 90), brief(0.9, 10, 20), brief(0.5, 50, 10));
        let rows = [
            ("web".to_owned(), Some(&a)),
            ("DB".to_owned(), Some(&b)),
            ("app".to_owned(), None),
            ("cache".to_owned(), Some(&d)),
        ];
        assert_eq!(order(&rows, Column::Name), [2, 3, 1, 0]);
        assert_eq!(order(&rows, Column::Cpu), [1, 3, 0, 2], "unknown last");
        assert_eq!(order(&rows, Column::Memory), [3, 0, 1, 2], "then by name");
        assert_eq!(order(&rows, Column::Disk), [0, 1, 3, 2]);
        assert!(order(&[], Column::Net).is_empty());
    }

    fn roll(n: usize) -> Roll {
        let ids: Vec<String> = (0..n).map(|i| format!("h{i}")).collect();
        let mut r = Roll::default();
        r.set(&ids);
        r
    }

    #[test]
    fn a_host_that_fails_never_holds_up_the_others() {
        let mut r = roll(12);
        let first = r.next(S, |_| false);
        assert_eq!(first.len(), AT_ONCE);
        assert!(r.next(S, |_| false).is_empty(), "no more at a time");
        // One can't be reached: the next one has its place, and it comes back later by itself.
        r.failed("h0", Fault::Network, S);
        assert_eq!(r.next(S, |_| false), ["h8"]);
        assert_eq!(r.due(), Some(S * 31));
        for id in first.iter().skip(1) {
            r.up(id);
        }
        assert_eq!(r.next(S * 2, |_| false), ["h9", "h10", "h11"]);
        assert!(r.next(S * 30, |_| false).is_empty());
        assert_eq!(r.next(S * 31, |_| false), ["h0"]);
        // Less and less often, at most every ten minutes.
        let mut now = S * 31;
        let mut waits = Vec::new();
        for _ in 0..8 {
            r.failed("h0", Fault::Network, now);
            let due = r.due().expect("later");
            waits.push((due - now).as_secs());
            now = due;
            assert_eq!(r.next(now, |_| false), ["h0"]);
        }
        assert_eq!(waits, [60, 120, 240, 480, 600, 600, 600, 600]);
        r.up("h0");
        r.answered("h0");
        r.failed("h0", Fault::Network, now);
        assert_eq!(r.due(), Some(now + S * 30), "it had answered");
    }

    /// A wrong saved password on many hosts of one account.
    #[test]
    fn refused_passwords_stop_at_three_and_keys_go_on() {
        let password = |id: &str| id != "h7";
        let mut r = roll(8);
        assert_eq!(r.next(S, password), ["h0", "h1", "h2", "h7"]);
        r.failed("h0", Fault::SignIn, S);
        assert!(r.next(S, password).is_empty(), "two more may still fail");
        r.failed("h1", Fault::SignIn, S);
        r.failed("h2", Fault::SignIn, S);
        r.up("h7");
        assert!(r.next(S * 9999, password).is_empty() && r.held());
        assert_eq!(r.due(), None, "nothing goes on by itself");
        // Nobody looked for a while: no reason to send them again.
        r.park();
        assert!(!r.next(S * 9999, password).iter().any(|h| h != "h7"));
        r.retry(Some("h1"));
        assert!(!r.held());
        assert_eq!(r.next(S, password), ["h1", "h3", "h4"]);
        r.up("h1");
        assert_eq!(r.at("h0"), Some(At::Stopped), "only the pressed one");
        r.retry(None);
        assert_eq!(r.next(S, password), ["h0"]);
        // A refusal of a key doesn't count.
        let mut r = roll(5);
        assert_eq!(r.next(S, |_| false).len(), 5);
        for i in 0..5 {
            r.failed(&format!("h{i}"), Fault::SignIn, S);
        }
        assert!(!r.held());
        // Nor does one that was never tried.
        let mut r = roll(5);
        for _ in 0..5 {
            for id in r.next(S, |_| true) {
                r.failed(&id, Fault::Person, S);
            }
        }
        assert!(!r.held() && r.ids().all(|h| r.at(h) == Some(At::Stopped)));
    }

    #[test]
    fn the_list_changes_and_the_rest_stays() {
        let mut r = roll(3);
        r.next(S, |_| false);
        r.up("h1");
        r.failed("h2", Fault::Final, S);
        r.set(&["h2".into(), "x".into(), "h1".into(), "x".into()]);
        assert_eq!(r.ids().collect::<Vec<_>>(), ["h2", "x", "h1"]);
        assert_eq!(
            (r.at("h2"), r.at("x"), r.at("h1"), r.at("h0")),
            (Some(At::Stopped), Some(At::Waiting), Some(At::Up), None)
        );
        r.park();
        assert_eq!(
            (r.at("h2"), r.at("h1")),
            (Some(At::Stopped), Some(At::Waiting))
        );
        r.again("h2");
        assert_eq!(r.at("h2"), Some(At::Waiting));
        let many: Vec<String> = (0..500).map(|i| i.to_string()).collect();
        r.set(&many);
        assert_eq!(r.ids().count(), MAX_HOSTS);
        // Late answers of hosts that are gone.
        r.up("h1");
        r.failed("h1", Fault::SignIn, S);
        r.answered("h1");
        assert_eq!(r.at("h1"), None);
    }
}
