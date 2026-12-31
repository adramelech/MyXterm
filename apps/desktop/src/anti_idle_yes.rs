//! Anti-idle (SSH-115): for which saved sessions somebody at this computer has turned it on, in `anti-idle.toml` beside the
//! settings (review THREE_REQUESTS_R1 A8 to A10). It is no part of a session: an import, a copy, a backup, a team folder or
//! a sync folder can't bring it, and no agent can set it. What was said is for one address; PROD has a yes of its own.

use crate::kept_answers::Kept;
use myxterm_anti_idle::{Policy, Setting};
use myxterm_sessions::{Entry, Kind};
use std::collections::BTreeMap;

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

/// The address a yes is for: also as whom, and the way there, since a private address means another device behind another
/// server. A pane's own: [`crate::terminal_view::is_place_of`].
pub(crate) fn address(e: &Entry) -> String {
    let usual = match e.kind {
        Kind::Serial => return format!("serial:{}", e.serial.port.trim()),
        Kind::Telnet => myxterm_sessions::TELNET_PORT,
        Kind::Ssh | Kind::Mosh => 22,
        // Never kept awake ([`fits`]).
        Kind::Local | Kind::Rdp | Kind::Vnc | Kind::Web | Kind::Ftp | Kind::S3 => 0,
    };
    let port = e.port.unwrap_or(usual);
    let mut out = format!("{:?}:{}:{port}", e.kind, e.host.trim().to_lowercase());
    for (what, v) in [
        ("user", &e.user),
        ("jump", &e.jump),
        ("via", &e.desktop.tunnel_via),
    ] {
        if let Some(v) = v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            out.push_str(&format!(" {what}={v}"));
        }
    }
    out
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct All {
    #[serde(default)]
    session: BTreeMap<String, Yes>,
}

static ALL: Kept<All> = Kept::new("anti-idle.toml");

/// What a pane of `e` does. `prod`: as the pane is guarded now, which can be stricter than the session says.
pub(crate) fn of(e: &Entry, prod: bool) -> Option<Setting> {
    ALL.read(|a| a.session.get(&e.id)?.holds(e, prod, Policy::current()))
}

/// What was said for `e`, for the session window: nothing when it leads elsewhere now.
pub(crate) fn said(e: &Entry) -> Option<Yes> {
    ALL.read(|a| {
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
    ALL.change(|a| match &yes {
        Some(y) if a.session.len() < MAX || a.session.contains_key(id) => {
            a.session.insert(id.to_owned(), y.clone()).as_ref() != Some(y)
        }
        Some(_) => false,
        None => a.session.remove(id).is_some(),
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
            Entry {
                user: Some("root".into()),
                ..fw()
            },
            Entry {
                jump: Some("gate".into()),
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

    /// R2 S5: a pane that is still connected to where the session led before gets nothing of the new answer.
    #[test]
    fn a_new_address_is_not_the_old_panes() {
        use crate::terminal_view::{Identity, is_place_of};
        let at = |e: &Entry| Identity::Ssh(crate::connect::checked(e).expect("a target"));
        let old = Entry {
            user: Some("ops".into()),
            jump: Some("gate, inner".into()),
            ..fw()
        };
        assert!(is_place_of(&at(&old), &old));
        let same = Entry {
            host: "FW01.example".into(),
            port: Some(22),
            name: "other name".into(),
            ..old.clone()
        };
        assert!(is_place_of(&at(&old), &same));
        // It asked for the name.
        let asks = Entry {
            user: None,
            ..old.clone()
        };
        assert!(is_place_of(&at(&old), &asks));
        for new in [
            Entry {
                host: "fw02.example".into(),
                ..old.clone()
            },
            Entry {
                port: Some(2222),
                ..old.clone()
            },
            Entry {
                user: Some("root".into()),
                ..old.clone()
            },
            Entry {
                jump: Some("gate".into()),
                ..old.clone()
            },
            Entry {
                kind: Kind::Telnet,
                ..old.clone()
            },
        ] {
            assert!(!is_place_of(&at(&old), &new), "{new:?}");
        }
    }

    /// A serial session's device is its port.
    #[test]
    fn a_yes_for_a_serial_port_is_for_that_port() {
        let port = |p: &str| {
            let mut e = Entry {
                id: "s".into(),
                kind: Kind::Serial,
                ..fw()
            };
            e.serial.port = p.into();
            e
        };
        let e = port("COM3");
        say("s", Some(yes(&e))).unwrap();
        assert!(of(&e, false).is_some());
        assert_eq!(of(&port("COM4"), false), None);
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
