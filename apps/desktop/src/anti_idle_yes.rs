//! Anti-idle (SSH-115): for which saved sessions somebody at this computer has turned it on, in `anti-idle.toml` beside the
//! settings (review THREE_REQUESTS_R1 A8 to A10). It is no part of a session: an import, a copy, a backup, a team folder or
//! a sync folder can't bring it, and no agent can set it. What was said is for one address; PROD has a yes of its own.

use myxterm_anti_idle::{Policy, Setting};
use myxterm_sessions::{Entry, Kind};
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// Most sessions kept (far above any real use).
const MAX: usize = 20_000;

/// What was said in the session window.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Yes {
    /// Where the session led then.
    pub address: String,
    /// It was PROD, and the yes named the host.
    #[serde(default)]
    pub prod: bool,
    /// The same for Enter, which is an answer.
    #[serde(default)]
    pub prod_enter: bool,
    pub setting: Setting,
}

impl Yes {
    /// What of it holds for `e` as it is now.
    fn holds(&self, e: &Entry, prod: bool, policy: Policy) -> Option<Setting> {
        let enter = self.setting.keys == myxterm_anti_idle::Keys::Enter;
        let said = !prod || (self.prod && (self.prod_enter || !enter));
        (said && fits(e) && self.address == address(e))
            .then(|| policy.tighten(self.setting, prod))
            .flatten()
    }
}

/// Where the other end echoes what is typed and may end the session by itself.
pub(crate) fn fits(e: &Entry) -> bool {
    matches!(e.kind, Kind::Ssh | Kind::Telnet | Kind::Serial)
}

/// The address a yes is for.
pub(crate) fn address(e: &Entry) -> String {
    let port = match (e.kind, e.port) {
        (_, Some(p)) => p,
        (Kind::Telnet, None) => myxterm_sessions::TELNET_PORT,
        (_, None) => 22,
    };
    match e.kind {
        Kind::Serial => format!("serial:{}", e.host.trim()),
        k => format!("{k:?}:{}:{port}", e.host.trim().to_lowercase()),
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct All {
    #[serde(default)]
    session: BTreeMap<String, Yes>,
}

impl All {
    fn path() -> Option<std::path::PathBuf> {
        // One process runs one test; none writes beside the user's settings.
        (!cfg!(test))
            .then(myxterm_paths::config_dir)?
            .map(|d| d.join("anti-idle.toml"))
    }

    /// It is on nowhere when the file is missing or can't be read.
    fn load() -> All {
        (Self::path())
            .and_then(|p| myxterm_paths::store::read(&p).ok().flatten())
            .and_then(|b| toml::from_str(std::str::from_utf8(&b).ok()?).ok())
            .unwrap_or_default()
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = Self::path() else {
            return Ok(());
        };
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            myxterm_paths::store::ensure_private_dir(dir).map_err(|e| e.to_string())?;
        }
        myxterm_paths::store::write_atomic(&path, text.as_bytes(), false).map_err(|e| e.to_string())
    }
}

/// Read once, when the first saved session opens.
fn with<R>(f: impl FnOnce(&mut All) -> R) -> R {
    static ALL: Mutex<Option<All>> = Mutex::new(None);
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    f(all.get_or_insert_with(All::load))
}

/// What a pane of `e` does. `prod`: as the pane is guarded now, which can be stricter than the session says.
pub(crate) fn of(e: &Entry, prod: bool) -> Option<Setting> {
    with(|a| a.session.get(&e.id)?.holds(e, prod, Policy::current()))
}

/// What was said for `e`, for the session window: nothing when it leads elsewhere now.
pub(crate) fn said(e: &Entry) -> Option<Yes> {
    with(|a| {
        a.session
            .get(&e.id)
            .filter(|y| y.address == address(e))
            .cloned()
    })
}

/// Save was pressed in the session window.
pub(crate) fn say(id: &str, yes: Option<Yes>) -> Result<(), String> {
    if id.is_empty() {
        return Ok(());
    }
    with(|a| {
        let changed = match yes {
            Some(y) if a.session.len() < MAX || a.session.contains_key(id) => {
                a.session.insert(id.to_owned(), y.clone()) != Some(y)
            }
            Some(_) => false,
            None => a.session.remove(id).is_some(),
        };
        if changed { a.save() } else { Ok(()) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_anti_idle::Keys;

    fn entry(toml: &str) -> Entry {
        toml::from_str(toml).unwrap()
    }

    fn fw() -> Entry {
        entry("id = \"a\"\nname = \"fw\"\nhost = \"fw01.example\"\n")
    }

    fn yes(e: &Entry) -> Yes {
        Yes {
            address: address(e),
            prod: false,
            prod_enter: false,
            setting: Setting::default(),
        }
    }

    /// A8, A10: for this session at this address, and PROD needs its own words.
    #[test]
    fn a_yes_is_for_one_session_at_one_address() {
        let e = fw();
        assert_eq!(of(&e, false), None, "off by default");
        say("a", Some(yes(&e))).unwrap();
        assert_eq!(of(&e, false), Some(Setting::default()));
        assert_eq!(of(&e, true), None, "PROD later: off until said again");
        for other in [
            Entry {
                id: "b".into(),
                ..fw()
            },
            Entry {
                host: "fw02.example".into(),
                ..fw()
            },
            Entry {
                port: Some(2222),
                ..fw()
            },
            Entry {
                kind: Kind::Telnet,
                ..fw()
            },
            Entry {
                kind: Kind::Mosh,
                ..fw()
            },
        ] {
            assert_eq!(of(&other, false), None, "{other:?}");
        }
        let prod = Yes {
            prod: true,
            ..yes(&e)
        };
        say("a", Some(prod.clone())).unwrap();
        assert_eq!(of(&e, true), Some(Setting::default()));
        let enter = Setting {
            keys: Keys::Enter,
            ..Setting::default()
        };
        say(
            "a",
            Some(Yes {
                setting: enter,
                ..prod.clone()
            }),
        )
        .unwrap();
        assert_eq!(of(&e, true), None, "Enter on PROD is a second yes");
        say(
            "a",
            Some(Yes {
                setting: enter,
                prod_enter: true,
                ..prod
            }),
        )
        .unwrap();
        assert_eq!(of(&e, true), Some(enter));
        say("a", None).unwrap();
        assert_eq!(of(&e, false), None);
    }

    #[test]
    fn a_policy_is_asked_each_time() {
        let e = fw();
        let y = Yes {
            prod: true,
            ..yes(&e)
        };
        let p = Policy {
            forbid_prod: true,
            ..Policy::default()
        };
        assert_eq!(y.holds(&e, true, p), None);
        assert!(y.holds(&e, false, p).is_some());
    }

    /// Nothing in a session's own file turns it on.
    #[test]
    fn no_session_file_brings_it() {
        let text = toml::to_string(&fw()).unwrap();
        assert!(!text.contains("idle"), "{text}");
    }
}
