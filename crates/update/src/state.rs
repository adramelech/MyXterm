//! The persisted update state (`<data dir>/updates/state.json`). No secrets, no identifiers. A missing or damaged
//! file is the default state: consent undecided, so nothing automatic happens.
//!
//! The last verified offer is kept as the raw signed bytes and re-verified on load, so editing this file can't
//! make the app offer something unsigned.

use crate::Secs;
use crate::decision::{Decisions, Offer};
use crate::metadata::Severity;
use crate::schedule::{self, Consent, Environment, Frequency, Schedule};
use crate::source::Policy;
use crate::verify::{KeyRecord, KeyState};
use crate::version::{self, Version};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Largest state file read.
const STATE_MAX: u64 = 512 * 1024;

/// The outcome of the last check, for the Updates page ("Checked 14:02, verified").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastResult {
    pub at: Secs,
    /// One line, shown as is.
    pub text: String,
    pub ok: bool,
    /// Where the answer came from (host).
    pub source: String,
    /// Signed data was refused, expired or older than seen, or the clock is wrong: "Update check needs attention".
    #[serde(default)]
    pub attention: bool,
}

/// The signed bytes of the last offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedOffer {
    pub metadata: String,
    pub signature: String,
    pub source: String,
    pub verified_at: Secs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    pub consent: Consent,
    pub frequency: Frequency,
    /// "Include preview builds" as last set by the user (owner decision 3). Read it through [`State::previews`]:
    /// until the user sets the switch ([`State::previews_set`]), a pre-release install follows pre-releases.
    pub include_previews: bool,
    /// The user has set "Include preview builds" themselves. Every state file written before this field existed holds
    /// `include_previews: false` (all fields are saved), which nobody chose, so a missing field means "not set".
    pub previews_set: bool,
    /// "When an update is found: download it, install when I quit". Off by default ("Tell me").
    pub auto_download: bool,
    /// Launch counter (stops counting at 1000).
    pub launches: u32,
    pub schedule: Schedule,
    pub decisions: Decisions,
    /// Remembered key rotations. Kept in its own file (`keys.json`, [`load_keys`]) so a damaged state file can't
    /// make this client forget a rotation.
    #[serde(skip)]
    pub keys: KeyRecord,
    /// Which builds of MyXterm's own X server must not start. In its own file ([`crate::xserver`]).
    #[serde(skip)]
    pub x_server: crate::xserver::Stop,
    /// The newest signed metadata seen (signing date, version): an older file from any source is "older
    /// information", never an offer (replay of a superseded `latest.json`).
    pub newest_seen: Option<(Secs, String)>,
    pub last_result: Option<LastResult>,
    pub offer: Option<SavedOffer>,
    /// When the build-age notice was last shown.
    pub build_notice_at: Option<Secs>,
    /// The offer that the window "a new version is available" was last seen for.
    pub window: Option<WindowSeen>,
    /// On how many launches the "update checks are on" disclosure was shown ([`crate::schedule::show_disclosure`];
    /// OK and Turn off set it to the maximum).
    pub disclosure_shown: u32,
}

/// The window about a new version was seen for this offer: once per version, also after a restart. The record is for a
/// version at a severity (Fable review F1): the same version re-signed with a higher severity, or now below its minimum
/// safe version, is new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WindowSeen {
    pub version: String,
    pub severity: Severity,
    pub installed_unsafe: bool,
}

impl WindowSeen {
    /// This record already covers `offer` (same version, at least as severe).
    fn covers(&self, offer: &Offer) -> bool {
        self.version == offer.version.to_string()
            && self.severity >= offer.severity
            && (self.installed_unsafe || !offer.installed_unsafe)
    }
}

impl State {
    /// "Include preview builds" in effect for this copy (BUG-051): a policy lock (`allow_previews = false`) wins; then
    /// the user's own choice once they have set the switch; left untouched, a pre-release install (`0.1.0-rc.3`) gets
    /// pre-releases, since it is on that channel already, and a stable install gets stable releases only.
    pub fn previews(&self, policy: &Policy, installed: &Version) -> bool {
        if policy.allow_previews == Some(false) {
            return false;
        }
        if self.previews_set {
            self.include_previews
        } else {
            self.include_previews || version::is_prerelease(installed)
        }
    }

    /// The user turns "Include preview builds" on or off: from now on that choice is kept, whatever the version.
    pub fn set_previews(&mut self, on: bool) {
        self.include_previews = on;
        self.previews_set = true;
    }

    /// Whether the window about `offer` is to come up now: MyXterm looks for updates by itself here (not turned off,
    /// offline, or left to a policy or package manager), the offer isn't skipped or snoozed and didn't fail on this
    /// computer, and it wasn't seen yet. `busy`: a dialog, a question or the lock has the screen, so it waits.
    pub fn window_due(&self, offer: &Offer, env: Environment, busy: bool, now: Secs) -> bool {
        !busy
            && !self.window.as_ref().is_some_and(|w| w.covers(offer))
            && schedule::next_due(self.consent, self.frequency, &self.schedule, env).is_some()
            && self.decisions.indicator_visible(offer, now)
            && !self.decisions.failed.contains(&offer.version.to_string())
    }

    /// The window about `offer` was seen (persist the state afterwards).
    pub fn window_seen(&mut self, offer: &Offer) {
        self.window = Some(WindowSeen {
            version: offer.version.to_string(),
            severity: offer.severity,
            installed_unsafe: offer.installed_unsafe,
        });
    }

    /// One more launch (call once per process start).
    pub fn count_launch(&mut self) {
        self.launches = self.launches.saturating_add(1).min(1000);
    }
}

/// Loads the state; anything unreadable is the default.
pub fn load(path: &Path) -> State {
    let Ok(m) = std::fs::metadata(path) else {
        return State::default();
    };
    if m.len() > STATE_MAX {
        return State::default();
    }
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves the state atomically.
pub fn save(path: &Path, s: &State) -> std::io::Result<()> {
    let b = serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?;
    crate::swap::write_atomic(path, &b)
}

/// The key-rotation record: missing → none; present but unreadable, oversized or not JSON → damaged (fail closed).
/// Its root signature is checked where it is used ([`crate::verify::verify`]).
pub fn load_keys(path: &Path) -> KeyRecord {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => KeyRecord::None,
        Err(_) => KeyRecord::Damaged,
        Ok(m) if !m.is_file() || m.len() > 16 * 1024 => KeyRecord::Damaged,
        Ok(_) => std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<KeyState>(&b).ok())
            .map_or(KeyRecord::Damaged, KeyRecord::Known),
    }
}

/// Writes the key-rotation record (atomically; before the state file, so a crash between the two keeps the key).
pub fn save_keys(path: &Path, k: &KeyState) -> std::io::Result<()> {
    let b = serde_json::to_vec_pretty(k).map_err(std::io::Error::other)?;
    crate::swap::write_atomic(path, &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_damaged_and_oversized_files_are_the_undecided_default() {
        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join("state.json");
        assert_eq!(load(&p), State::default());
        assert_eq!(load(&p).consent, Consent::Undecided);
        std::fs::write(&p, "{not json").expect("w");
        assert_eq!(load(&p), State::default());
        std::fs::write(&p, vec![b' '; 600 * 1024]).expect("w");
        assert_eq!(load(&p), State::default());
    }

    #[test]
    fn state_round_trips_and_old_files_keep_defaults() {
        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join("updates/state.json");
        let mut s = State {
            consent: Consent::On,
            frequency: Frequency::Weekly,
            include_previews: true,
            ..State::default()
        };
        s.count_launch();
        s.schedule.last_success = Some(5);
        save(&p, &s).expect("save");
        assert_eq!(load(&p), s);
        std::fs::write(&p, r#"{"consent":"off"}"#).expect("w");
        let old = load(&p);
        assert_eq!(old.consent, Consent::Off);
        assert_eq!(old.frequency, Frequency::LaunchAndDaily);
        assert!(!old.include_previews && !old.auto_download);
    }

    #[test]
    fn the_key_record_survives_a_damaged_state_file_and_fails_closed_itself() {
        let dir = tempfile::tempdir().expect("d");
        let (st, keys) = (dir.path().join("state.json"), dir.path().join("keys.json"));
        assert_eq!(load_keys(&keys), KeyRecord::None);
        let k = KeyState {
            seq: 3,
            release: "RWQ".into(),
            statement: "s".into(),
            signature: "g".into(),
        };
        save_keys(&keys, &k).expect("save");
        std::fs::write(&st, "{not json").expect("w");
        assert_eq!(load(&st), State::default());
        assert_eq!(
            load_keys(&keys),
            KeyRecord::Known(k),
            "the state file can't take it along"
        );
        std::fs::write(&keys, "{oops").expect("w");
        assert_eq!(load_keys(&keys), KeyRecord::Damaged);
        std::fs::write(&keys, vec![b' '; 20 * 1024]).expect("w");
        assert_eq!(load_keys(&keys), KeyRecord::Damaged);
    }

    fn v(s: &str) -> Version {
        version::parse(s).expect(s)
    }

    #[test]
    fn a_pre_release_install_follows_pre_releases_until_the_user_says_otherwise() {
        let open = Policy::default();
        let locked = Policy {
            allow_previews: Some(false),
            ..Policy::default()
        };
        let (rc, stable) = (v("0.1.0-rc.3"), v("1.2.0"));
        let untouched = State::default();
        assert!(
            untouched.previews(&open, &rc),
            "an RC install is on the RC channel"
        );
        assert!(
            !untouched.previews(&open, &stable),
            "stable installs stay stable"
        );
        assert!(!untouched.previews(&locked, &rc), "the policy lock wins");
        let mut off = State::default();
        off.set_previews(false);
        assert!(!off.previews(&open, &rc), "an explicit off wins");
        let mut on = State::default();
        on.set_previews(true);
        assert!(on.previews(&open, &stable));
        assert!(
            !on.previews(&locked, &stable),
            "the policy lock wins over an explicit on"
        );
        // Files from earlier versions: `include_previews: false` was always written and never chosen.
        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join("state.json");
        std::fs::write(&p, r#"{"consent":"on","include_previews":false}"#).expect("w");
        let old = load(&p);
        assert!(!old.previews_set);
        assert!(old.previews(&open, &rc) && !old.previews(&open, &stable));
        std::fs::write(&p, r#"{"consent":"on","include_previews":true}"#).expect("w");
        assert!(load(&p).previews(&open, &stable), "an earlier on stays on");
        // The explicit choice survives a save and a load.
        save(&p, &off).expect("save");
        assert!(!load(&p).previews(&open, &rc));
    }

    fn offer(v: &str, severity: Severity) -> Offer {
        Offer {
            version: version::parse(v).expect(v),
            severity,
            installed_unsafe: false,
        }
    }

    /// A copy that checks by itself.
    const CHECKS: Environment = Environment {
        offline: false,
        policy_off: false,
        unavailable: false,
        default_on: true,
    };
    const NOW: Secs = 1_800_000_000;

    #[test]
    fn the_window_comes_once_per_version_also_after_a_restart() {
        let due = |s: &State, o: &Offer| s.window_due(o, CHECKS, false, NOW);
        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join("state.json");
        // A file of an earlier version, with the record of its toast: loads, and nothing was seen.
        std::fs::write(
            &p,
            r#"{"consent":"on","toast":{"version":"1.1.0","shows":3,"told":true}}"#,
        )
        .expect("w");
        let mut s = load(&p);
        assert_eq!((s.consent, &s.window), (Consent::On, &None));
        let o = offer("1.1.0", Severity::None);
        // Something else has the screen: it waits, and is still owed.
        assert!(!s.window_due(&o, CHECKS, true, NOW));
        assert!(due(&s, &o));
        assert!(due(&s, &o), "asking is not seeing");
        s.window_seen(&o);
        save(&p, &s).expect("save");
        let mut s = load(&p);
        assert!(!due(&s, &o), "after a restart too");
        let newer = offer("1.1.1", Severity::None);
        assert!(due(&s, &newer));
        s.window_seen(&newer);
        // Re-signed as a security release, or now below its minimum safe version: once more.
        let raised = offer("1.1.1", Severity::High);
        assert!(due(&s, &raised));
        s.window_seen(&raised);
        assert!(!due(&s, &raised) && !due(&s, &newer), "covered");
        let unsafe_now = Offer {
            installed_unsafe: true,
            ..raised
        };
        assert!(due(&s, &unsafe_now));
    }

    #[test]
    fn the_window_stays_away_where_checks_are_off_or_the_version_is_not_wanted() {
        use crate::decision::Snooze;
        let o = offer("1.1.0", Severity::None);
        let due = |s: &State, env| s.window_due(&o, env, false, NOW);
        let s = State::default();
        assert!(due(&s, CHECKS), "on by default");
        for (why, env) in [
            (
                "offline",
                Environment {
                    offline: true,
                    ..CHECKS
                },
            ),
            (
                "policy",
                Environment {
                    policy_off: true,
                    ..CHECKS
                },
            ),
            (
                "store",
                Environment {
                    unavailable: true,
                    ..CHECKS
                },
            ),
            (
                "package manager",
                Environment {
                    default_on: false,
                    ..CHECKS
                },
            ),
        ] {
            assert!(!due(&s, env), "{why}");
        }
        let with = |change: &dyn Fn(&mut State)| {
            let mut s = State::default();
            change(&mut s);
            due(&s, CHECKS)
        };
        assert!(!with(&|s| s.consent = Consent::Off));
        assert!(!with(&|s| s.frequency = Frequency::OnlyWhenAsked));
        assert!(!with(&|s| s.decisions.mark_failed("1.1.0")));
        assert!(!with(&|s| {
            s.decisions.skip(&o, NOW);
        }));
        assert!(!with(&|s| {
            s.decisions.remind_later(&o, Snooze::Day, NOW);
        }));
    }

    #[test]
    fn launch_counter_saturates() {
        let mut s = State {
            launches: 999,
            ..State::default()
        };
        s.count_launch();
        s.count_launch();
        assert_eq!(s.launches, 1000);
    }
}
