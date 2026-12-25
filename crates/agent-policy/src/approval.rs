//! In-memory approval state (design 7.1, 7.6, 8.2, 8.3; review R2-M10, R2-M12, R2-S17).
//!
//! Nothing here is ever read from or written to disk: every app start begins with every grant at "approve each"
//! whatever the files say. Every rule takes the monotonic `now` as an argument (no timers, no clock reads inside), so
//! windows are evaluated lazily when they are used and "idle means 0 %" holds.

use crate::rules::limits;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Identifies one agent SSH connection (a new connection ends every repeat window bound to the old one).
pub type ConnectionId = u64;

/// What an exact-repeat window is bound to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepeatKey {
    pub client: String,
    pub grant: String,
    pub profile: String,
    pub connection: ConnectionId,
}

/// The file a repeat window is bound to, as MyXterm read it (design MCP_SCRIPT_FILES 7). Every run of the window reads
/// the file again and runs only while both are the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBinding {
    /// The resolved path, as the host gave it.
    pub real_path: String,
    pub sha256: [u8; 32],
    /// For the audit record and the notice only.
    pub size: u64,
}

impl FileBinding {
    pub fn same_as(&self, other: &FileBinding) -> bool {
        self.real_path == other.real_path && self.sha256 == other.sha256
    }
}

#[derive(Debug, Clone)]
struct RepeatWindow {
    command: String,
    file: Option<FileBinding>,
    until: Instant,
    runs_left: u32,
    used: u32,
    id: u64,
}

/// "Approve this exact command again" windows: identical text on the same client, grant, profile and connection, at
/// most [`limits::REPEAT_RUNS`] more runs, ended by revoke, suspension, pause, class change, a new connection, restart.
#[derive(Debug, Default)]
pub struct RepeatWindows {
    open: HashMap<RepeatKey, Vec<RepeatWindow>>,
    next_id: u64,
}

/// A run allowed by a repeat window: which window and which run (for the audit record).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatRun {
    pub window: u64,
    pub run: u32,
    /// The file the window is bound to: compared before the command is sent.
    pub file: Option<FileBinding>,
}

impl RepeatWindows {
    /// Opens a window for `command` after the human approved it with "approve again". `length` must be one of
    /// [`limits::REPEAT_WINDOWS`]; anything else is refused (`None`).
    pub fn open(
        &mut self,
        key: RepeatKey,
        command: &str,
        file: Option<FileBinding>,
        length: Duration,
        now: Instant,
    ) -> Option<u64> {
        if !limits::REPEAT_WINDOWS.contains(&length) {
            return None;
        }
        self.next_id += 1;
        let id = self.next_id;
        let list = self.open.entry(key).or_default();
        list.retain(|w| w.command != command);
        list.push(RepeatWindow {
            command: command.to_string(),
            file,
            until: now + length,
            runs_left: limits::REPEAT_RUNS,
            used: 0,
            id,
        });
        Some(id)
    }

    /// Uses one run if an open window covers exactly `command` under `key`.
    pub fn take(&mut self, key: &RepeatKey, command: &str, now: Instant) -> Option<RepeatRun> {
        let list = self.open.get_mut(key)?;
        list.retain(|w| w.until > now && w.runs_left > 0);
        let w = list.iter_mut().find(|w| w.command == command)?;
        w.runs_left -= 1;
        w.used += 1;
        let run = RepeatRun {
            window: w.id,
            run: w.used,
            file: w.file.clone(),
        };
        list.retain(|w| w.runs_left > 0);
        Some(run)
    }

    /// Whether a window covers `command` (for the card's "approval state in force" line), without using it.
    pub fn covers(&self, key: &RepeatKey, command: &str, now: Instant) -> Option<(u32, Instant)> {
        self.open.get(key)?.iter().find_map(|w| {
            (w.command == command && w.until > now && w.runs_left > 0)
                .then_some((w.runs_left, w.until))
        })
    }

    /// Ends one window (its file changed).
    pub fn end_window(&mut self, id: u64) {
        for list in self.open.values_mut() {
            list.retain(|w| w.id != id);
        }
    }

    pub fn end_client(&mut self, client: &str) {
        self.open.retain(|k, _| k.client != client);
    }

    pub fn end_grant(&mut self, grant: &str) {
        self.open.retain(|k, _| k.grant != grant);
    }

    pub fn end_profile(&mut self, profile: &str) {
        self.open.retain(|k, _| k.profile != profile);
    }

    pub fn end_connection(&mut self, connection: ConnectionId) {
        self.open.retain(|k, _| k.connection != connection);
    }

    pub fn end_all(&mut self) {
        self.open.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.open.values().all(|l| l.is_empty())
    }
}

/// Events inside a sliding window, pruned on use.
#[derive(Debug, Default)]
struct Window {
    at: VecDeque<Instant>,
}

impl Window {
    fn count(&mut self, span: Duration, now: Instant) -> usize {
        while self
            .at
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= span)
        {
            self.at.pop_front();
        }
        self.at.len()
    }

    fn push(&mut self, span: Duration, now: Instant, cap: usize) {
        self.count(span, now);
        if self.at.len() >= cap {
            self.at.pop_front();
        }
        self.at.push_back(now);
    }
}

/// The velocity brake (design 8.3): after more than [`limits::VELOCITY_APPROVALS`] approvals in
/// [`limits::VELOCITY_WINDOW`] the arming delay rises to [`limits::ARMING_BRAKED`].
#[derive(Debug, Default)]
pub struct VelocityBrake {
    approvals: Window,
}

impl VelocityBrake {
    pub fn record_approval(&mut self, now: Instant) {
        self.approvals
            .push(limits::VELOCITY_WINDOW, now, 4 * limits::VELOCITY_APPROVALS);
    }

    /// Approvals in the window (shown on the card when braked).
    pub fn recent(&mut self, now: Instant) -> usize {
        self.approvals.count(limits::VELOCITY_WINDOW, now)
    }

    pub fn arming_delay(&mut self, now: Instant) -> Duration {
        if self.recent(now) > limits::VELOCITY_APPROVALS {
            limits::ARMING_BRAKED
        } else {
            limits::ARMING
        }
    }
}

/// Rejection-based pause (design 8.3): [`limits::REJECTIONS_TO_PAUSE`] rejections in [`limits::REJECTION_WINDOW`].
#[derive(Debug, Default)]
pub struct RejectionCounter {
    rejections: Window,
}

impl RejectionCounter {
    /// Records a rejection; true when the client must now be paused.
    pub fn record(&mut self, now: Instant) -> bool {
        self.rejections
            .push(limits::REJECTION_WINDOW, now, limits::REJECTIONS_TO_PAUSE);
        let n = self.rejections.count(limits::REJECTION_WINDOW, now);
        if n >= limits::REJECTIONS_TO_PAUSE {
            self.rejections.at.clear();
            true
        } else {
            false
        }
    }
}

/// A token bucket (request rate per client, review R2-M10).
#[derive(Debug, Clone)]
pub struct TokenBucket {
    capacity: f64,
    per_sec: f64,
    tokens: f64,
    last: Option<Instant>,
}

impl TokenBucket {
    pub fn per_minute(n: u32) -> TokenBucket {
        TokenBucket {
            capacity: f64::from(n),
            per_sec: f64::from(n) / 60.0,
            tokens: f64::from(n),
            last: None,
        }
    }

    /// Takes one token if there is one.
    pub fn take(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last {
            let dt = now.saturating_duration_since(last).as_secs_f64();
            self.tokens = (self.tokens + dt * self.per_sec).min(self.capacity);
        }
        self.last = Some(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// At most one connection attempt per client and profile per [`limits::CONNECT_INTERVAL`] (design 9).
#[derive(Debug, Default)]
pub struct ConnectLimiter {
    last: HashMap<(String, String), Instant>,
}

impl ConnectLimiter {
    pub fn try_attempt(&mut self, client: &str, profile: &str, now: Instant) -> bool {
        self.last
            .retain(|_, t| now.saturating_duration_since(*t) < limits::CONNECT_INTERVAL);
        let k = (client.to_string(), profile.to_string());
        if self.last.contains_key(&k) {
            return false;
        }
        self.last.insert(k, now);
        true
    }
}

/// "New command on this host" / "ran N times" (review S3 of revision 1): counted in memory for this app run.
#[derive(Debug, Default)]
pub struct RunCounter {
    runs: HashMap<(String, String, String), u32>,
}

/// Most distinct commands counted; past it, the oldest counts are forgotten (they then show as new).
const RUN_COUNTER_CAP: usize = 4096;

impl RunCounter {
    pub fn ran(&self, grant: &str, profile: &str, command: &str) -> u32 {
        self.runs
            .get(&(grant.into(), profile.into(), command.into()))
            .copied()
            .unwrap_or(0)
    }

    pub fn record(&mut self, grant: &str, profile: &str, command: &str) {
        if self.runs.len() >= RUN_COUNTER_CAP {
            self.runs.clear();
        }
        *self
            .runs
            .entry((grant.into(), profile.into(), command.into()))
            .or_default() += 1;
    }
}

/// The arming state of one approval card (design 8.2, review R2-M12). The UI reports when the card **becomes
/// presented**; every new render (content change) gets a new token; a decision is accepted only for the current
/// render, after the arming delay since it was last presented.
#[derive(Debug, Clone)]
pub struct Arming {
    render: u64,
    presented_at: Option<Instant>,
    delay: Duration,
}

/// Why a decision was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotArmed {
    /// The card was never presented, or is not presented now.
    NotPresented,
    /// The decision was made on an older render of the card.
    StaleRender,
    /// Too soon after the card became presented.
    TooSoon,
}

impl Arming {
    pub fn new(delay: Duration) -> Arming {
        Arming {
            render: 1,
            presented_at: None,
            delay,
        }
    }

    pub fn render(&self) -> u64 {
        self.render
    }

    /// The card's content changed: new render token, not presented until the UI says so again.
    pub fn changed(&mut self, delay: Duration) -> u64 {
        self.render += 1;
        self.presented_at = None;
        self.delay = delay;
        self.render
    }

    /// The UI shows the card (tab selected, window active, nothing covering it). Restarts the delay.
    pub fn presented(&mut self, render: u64, now: Instant) {
        if render == self.render {
            self.presented_at = Some(now);
        }
    }

    /// The card stopped being presented (tab switched, overlay, window inactive).
    pub fn hidden(&mut self) {
        self.presented_at = None;
    }

    pub fn check(&self, render: u64, now: Instant) -> Result<(), NotArmed> {
        if render != self.render {
            return Err(NotArmed::StaleRender);
        }
        let Some(at) = self.presented_at else {
            return Err(NotArmed::NotPresented);
        };
        if now.saturating_duration_since(at) < self.delay {
            return Err(NotArmed::TooSoon);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(conn: ConnectionId) -> RepeatKey {
        RepeatKey {
            client: "opencode-7f3a".into(),
            grant: "g1".into(),
            profile: "p1".into(),
            connection: conn,
        }
    }

    #[test]
    fn repeat_windows_match_identical_text_only_and_stop_after_twenty() {
        let t0 = Instant::now();
        let mut w = RepeatWindows::default();
        assert!(
            w.open(key(1), "uptime", None, Duration::from_secs(7), t0)
                .is_none()
        );
        let id = w
            .open(key(1), "uptime", None, limits::REPEAT_WINDOWS[1], t0)
            .unwrap();
        assert!(w.take(&key(1), "uptime ", t0).is_none());
        assert!(w.take(&key(1), "Uptime", t0).is_none());
        assert!(w.take(&key(1), "uptime; id", t0).is_none());
        assert!(w.take(&key(2), "uptime", t0).is_none(), "new connection");
        for run in 1..=limits::REPEAT_RUNS {
            assert_eq!(
                w.take(&key(1), "uptime", t0),
                Some(RepeatRun {
                    window: id,
                    run,
                    file: None
                })
            );
        }
        assert!(w.take(&key(1), "uptime", t0).is_none());
    }

    #[test]
    fn repeat_windows_expire_and_end() {
        let t0 = Instant::now();
        let mut w = RepeatWindows::default();
        w.open(key(1), "df -h", None, limits::REPEAT_WINDOWS[0], t0)
            .unwrap();
        assert!(w.covers(&key(1), "df -h", t0).is_some());
        assert!(
            w.take(&key(1), "df -h", t0 + limits::REPEAT_WINDOWS[0])
                .is_none()
        );
        for end in 0..5 {
            let mut w = RepeatWindows::default();
            w.open(key(1), "df -h", None, limits::REPEAT_WINDOWS[2], t0)
                .unwrap();
            match end {
                0 => w.end_client("opencode-7f3a"),
                1 => w.end_grant("g1"),
                2 => w.end_profile("p1"),
                3 => w.end_connection(1),
                _ => w.end_all(),
            }
            assert!(w.take(&key(1), "df -h", t0).is_none(), "end {end}");
            assert!(w.is_empty());
        }
    }

    #[test]
    fn velocity_brake_raises_the_arming_delay() {
        let t0 = Instant::now();
        let mut v = VelocityBrake::default();
        for i in 0..limits::VELOCITY_APPROVALS {
            v.record_approval(t0 + Duration::from_secs(i as u64));
        }
        assert_eq!(v.arming_delay(t0 + Duration::from_secs(20)), limits::ARMING);
        v.record_approval(t0 + Duration::from_secs(21));
        assert_eq!(
            v.arming_delay(t0 + Duration::from_secs(22)),
            limits::ARMING_BRAKED
        );
        assert_eq!(
            v.arming_delay(t0 + limits::VELOCITY_WINDOW + Duration::from_secs(30)),
            limits::ARMING
        );
    }

    #[test]
    fn rejections_pause_after_five_in_ten_minutes() {
        let t0 = Instant::now();
        let mut r = RejectionCounter::default();
        for i in 0..4 {
            assert!(!r.record(t0 + Duration::from_secs(i)));
        }
        assert!(r.record(t0 + Duration::from_secs(5)));
        // Spread out: never pauses.
        let mut r = RejectionCounter::default();
        for i in 0..20u64 {
            assert!(!r.record(t0 + limits::REJECTION_WINDOW / 4 * i as u32));
        }
    }

    #[test]
    fn token_bucket_and_connect_limiter() {
        let t0 = Instant::now();
        let mut b = TokenBucket::per_minute(30);
        for _ in 0..30 {
            assert!(b.take(t0));
        }
        assert!(!b.take(t0));
        assert!(b.take(t0 + Duration::from_secs(2)));
        let mut c = ConnectLimiter::default();
        assert!(c.try_attempt("a", "p", t0));
        assert!(!c.try_attempt("a", "p", t0 + Duration::from_secs(29)));
        assert!(c.try_attempt("a", "q", t0));
        assert!(c.try_attempt("a", "p", t0 + limits::CONNECT_INTERVAL));
    }

    #[test]
    fn run_counter_marks_new_commands() {
        let mut r = RunCounter::default();
        assert_eq!(r.ran("g", "p", "ls"), 0);
        r.record("g", "p", "ls");
        r.record("g", "p", "ls");
        assert_eq!(r.ran("g", "p", "ls"), 2);
        assert_eq!(r.ran("g", "p", "ls -a"), 0);
    }

    #[test]
    fn arming_needs_presentation_current_render_and_delay() {
        let t0 = Instant::now();
        let mut a = Arming::new(limits::ARMING);
        let r = a.render();
        assert_eq!(
            a.check(r, t0 + Duration::from_secs(5)),
            Err(NotArmed::NotPresented)
        );
        a.presented(r, t0);
        assert_eq!(
            a.check(r, t0 + Duration::from_millis(100)),
            Err(NotArmed::TooSoon)
        );
        assert_eq!(a.check(r, t0 + limits::ARMING), Ok(()));
        // Becoming presented again restarts the delay.
        a.hidden();
        a.presented(r, t0 + Duration::from_secs(10));
        assert_eq!(
            a.check(r, t0 + Duration::from_millis(10_100)),
            Err(NotArmed::TooSoon)
        );
        // A content change makes old renders stale.
        let r2 = a.changed(limits::ARMING_BRAKED);
        a.presented(r2, t0 + Duration::from_secs(20));
        assert_eq!(
            a.check(r, t0 + Duration::from_secs(30)),
            Err(NotArmed::StaleRender)
        );
        assert_eq!(
            a.check(r2, t0 + Duration::from_millis(21_000)),
            Err(NotArmed::TooSoon)
        );
        assert_eq!(a.check(r2, t0 + Duration::from_secs(22)), Ok(()));
        // Presenting an old render does nothing.
        a.hidden();
        a.presented(r, t0 + Duration::from_secs(40));
        assert_eq!(
            a.check(r2, t0 + Duration::from_secs(50)),
            Err(NotArmed::NotPresented)
        );
    }

    #[test]
    fn a_window_keeps_its_file_and_ends_by_id() {
        let t0 = Instant::now();
        let file = FileBinding {
            real_path: "/srv/x.sh".into(),
            sha256: [7; 32],
            size: 3,
        };
        let mut w = RepeatWindows::default();
        let len = limits::REPEAT_WINDOWS[0];
        let a = w
            .open(key(1), "./x.sh", Some(file.clone()), len, t0)
            .unwrap();
        w.open(key(1), "uptime", None, len, t0).unwrap();
        for run in 1..=limits::REPEAT_RUNS - 1 {
            let r = w.take(&key(1), "./x.sh", t0).unwrap();
            assert_eq!((r.window, r.run, r.file.as_ref()), (a, run, Some(&file)));
        }
        w.end_window(a);
        assert!(w.take(&key(1), "./x.sh", t0).is_none());
        assert!(w.take(&key(1), "uptime", t0).is_some(), "only that window");
        // The same bytes behind another path (a link that moved) are not the same file.
        let mut moved = file.clone();
        moved.real_path = "/srv/v2/x.sh".into();
        assert!(!file.same_as(&moved));
        let mut longer = file.clone();
        longer.size = 4;
        assert!(file.same_as(&longer), "size is for display");
    }
}
