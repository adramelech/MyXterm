//! The persisted update state (`<data dir>/updates/state.json`). No secrets, no identifiers. A missing or damaged
//! file is the default state: consent undecided, so nothing automatic happens.
//!
//! The last verified offer is kept as the raw signed bytes and re-verified on load, so editing this file can't
//! make the app offer something unsigned.

use crate::Secs;
use crate::decision::{Decisions, Offer};
use crate::metadata::Severity;
use crate::schedule::{Consent, Frequency, Schedule};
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
    /// The "is available" toast of the latest offer: how often it was shown and whether the user was told.
    pub toast: Option<ToastRecord>,
    /// On how many launches the "update checks are on" disclosure was shown ([`crate::schedule::show_disclosure`];
    /// OK and Turn off set it to the maximum).
    pub disclosure_shown: u32,
}

/// Most times the "is available" toast is shown for one offer without the user having been told.
pub const TOAST_SHOWS_MAX: u32 = 3;

/// The "is available" toast for one offer (Fable review M1/F1). Shown after a check, at most [`TOAST_SHOWS_MAX`]
/// times, until the user was told: they clicked Details or closed it, or it stayed on screen in an active window for
/// its full time. The record is for a version at a severity: the same version re-signed with a higher severity, or
/// now below its minimum safe version, is a new announcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ToastRecord {
    pub version: String,
    pub severity: Severity,
    pub installed_unsafe: bool,
    pub shows: u32,
    pub told: bool,
}

impl ToastRecord {
    /// This record already announces `offer` (same version, at least as severe).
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

    /// After a check found `offer`: whether to show the "is available" toast. Only while the offer would show in the
    /// status bar (not skipped, not snoozed, not failed here unless it is a security release), and only until the
    /// user was told about this version at this severity, at most [`TOAST_SHOWS_MAX`] times.
    pub fn toast_due(&self, offer: &Offer, now: Secs) -> bool {
        if !self.decisions.indicator_visible(offer, now) {
            return false;
        }
        match &self.toast {
            Some(r) if r.covers(offer) => !r.told && r.shows < TOAST_SHOWS_MAX,
            _ => true,
        }
    }

    /// The toast for `offer` was put on screen (persist the state afterwards).
    pub fn toast_shown(&mut self, offer: &Offer) {
        match &mut self.toast {
            Some(r) if r.covers(offer) => r.shows = r.shows.saturating_add(1),
            slot => {
                *slot = Some(ToastRecord {
                    version: offer.version.to_string(),
                    severity: offer.severity,
                    installed_unsafe: offer.installed_unsafe,
                    shows: 1,
                    told: false,
                })
            }
        }
    }

    /// The user was told about `version` (clicked Details, closed the toast, or it stayed its full time in an active
    /// window): it is not shown again (persist the state afterwards).
    pub fn toast_told(&mut self, version: &str) {
        if let Some(r) = self.toast.as_mut()
            && r.version == version
        {
            r.told = true;
        }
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

    #[test]
    fn the_update_toast_returns_until_the_user_was_told_at_most_three_times() {
        use crate::decision::Snooze;
        const NOW: Secs = 1_800_000_000;
        let mut s = State::default();
        let o = offer("0.1.2", Severity::None);
        // Shown, but expired unseen (window inactive, evicted, app quit): owed again after the next check, 3 times.
        for i in 0..TOAST_SHOWS_MAX {
            assert!(s.toast_due(&o, NOW + i64::from(i) * 86_400), "show {i}");
            s.toast_shown(&o);
        }
        assert!(!s.toast_due(&o, NOW + 4 * 86_400), "at most three times");
        // Told: never again for this version, also after a save and a load.
        let mut s = State::default();
        assert!(s.toast_due(&o, NOW));
        s.toast_shown(&o);
        s.toast_told("0.1.2");
        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join("state.json");
        save(&p, &s).expect("save");
        let mut s = load(&p);
        assert!(!s.toast_due(&o, NOW + 86_400));
        // "Told" for another version changes nothing.
        s.toast_told("9.9.9");
        // A newer version is a new announcement.
        let newer = offer("0.1.3", Severity::None);
        assert!(s.toast_due(&newer, NOW + 2 * 86_400));
        s.toast_shown(&newer);
        s.toast_told("0.1.3");
        assert!(!s.toast_due(&newer, NOW + 2 * 86_400));
        // The same version re-signed as a security release (or now below its minimum safe version): once more.
        let raised = offer("0.1.3", Severity::High);
        assert!(s.toast_due(&raised, NOW + 3 * 86_400));
        s.toast_shown(&raised);
        s.toast_told("0.1.3");
        assert!(!s.toast_due(&raised, NOW + 3 * 86_400));
        assert!(
            !s.toast_due(&newer, NOW + 3 * 86_400),
            "a lower severity is covered"
        );
        let unsafe_now = Offer {
            installed_unsafe: true,
            ..raised.clone()
        };
        assert!(s.toast_due(&unsafe_now, NOW + 3 * 86_400));
        // Skipped: never.
        let mut s = State::default();
        let skipped = offer("0.2.0", Severity::None);
        s.decisions.skip(&skipped, NOW);
        assert!(!s.toast_due(&skipped, NOW));
        // Snoozed: not while the snooze runs; afterwards it is still owed.
        let mut s = State::default();
        let snoozed = offer("0.2.1", Severity::None);
        s.decisions.remind_later(&snoozed, Snooze::Day, NOW);
        assert!(!s.toast_due(&snoozed, NOW + 3600));
        assert!(s.toast_due(&snoozed, NOW + 86_400));
        // Files from earlier versions have no record: nothing was shown yet.
        std::fs::write(&p, r#"{"consent":"on"}"#).expect("w");
        let old = load(&p);
        assert_eq!(old.toast, None);
        assert_eq!(old.disclosure_shown, 0);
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
