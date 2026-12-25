//! "Who signs in?" (issue #465): the user name is asked on a tab that is not connected yet, before any process, DNS
//! query or socket. Quick Connect asks when the address names no user (a setting turns that off), a saved session when
//! "Ask for credentials on connect" is on. The rules are pure here; the card is part of the cold tab's
//! (`workspaces_view.rs`), which then connects in place with the name already in its target.

use crate::auth_card::TYPE_AHEAD_GRACE;
use myxterm_l10n::tr;
use std::time::Instant;

/// What Enter in the empty field does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Suggest {
    /// The name must be typed: PROD, or no name is known.
    Must,
    /// Signs in with this name.
    Name(String),
    /// System OpenSSH decides, as `ssh host` does: ssh_config's `User`, else the local name.
    OpenSsh,
}

/// The suggestion for one destination. `own`: the saved session's Username; `last`: the name that last signed in there.
pub(crate) fn suggest(
    prod: bool,
    builtin: bool,
    own: Option<&str>,
    last: Option<&str>,
    local: Option<&str>,
) -> Suggest {
    if prod {
        return Suggest::Must;
    }
    let named = [own, last]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|n| crate::connect::valid_user(n));
    match (named, local) {
        (Some(n), _) => Suggest::Name(n.to_string()),
        (None, _) if !builtin => Suggest::OpenSsh,
        (None, Some(l)) if crate::connect::valid_user(l) => Suggest::Name(l.to_string()),
        _ => Suggest::Must,
    }
}

/// The user a typed text signs in as (`None`: OpenSSH decides), or why it can't be sent.
pub(crate) fn answer(typed: &str, suggest: &Suggest) -> Result<Option<String>, String> {
    let t = typed.trim();
    if t.is_empty() {
        return match suggest {
            Suggest::Must => Err(tr!("Type the user name.").into()),
            Suggest::Name(n) => Ok(Some(n.clone())),
            Suggest::OpenSsh => Ok(None),
        };
    }
    if !crate::connect::valid_user(t) {
        return Err(tr!("invalid user name `{u}`", u = t));
    }
    Ok(Some(t.to_string()))
}

/// Keeps typing meant for a shell out of the name field: people press Enter on a host and go on typing. The field takes
/// nothing until the card has been up, and no key has come, for [`TYPE_AHEAD_GRACE`].
#[derive(Debug, Clone)]
pub(crate) struct BurstGuard {
    shown_at: Instant,
    last_key: Option<Instant>,
    open: bool,
    /// A key was held back: the card says typing was paused.
    pub paused: bool,
}

impl BurstGuard {
    pub fn new(now: Instant) -> BurstGuard {
        BurstGuard {
            shown_at: now,
            last_key: None,
            open: false,
            paused: false,
        }
    }

    fn quiet(&self, now: Instant) -> bool {
        let since = |t: Instant| now.saturating_duration_since(t) >= TYPE_AHEAD_GRACE;
        since(self.shown_at) && self.last_key.is_none_or(since)
    }

    /// Whether a key-down without Cmd / Ctrl reaches the card. A held Enter never does.
    pub fn key(&mut self, now: Instant, key: &str, held: bool) -> bool {
        if !self.open {
            if !held && self.quiet(now) {
                self.open = true;
            } else {
                self.last_key = Some(now);
                self.paused = true;
                return false;
            }
        }
        self.paused = false;
        !(held && matches!(key, "enter" | "space" | "escape"))
    }

    /// Whether a mouse click on Connect may act: the card may have appeared under a click aimed elsewhere.
    pub fn click(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.shown_at) >= TYPE_AHEAD_GRACE
    }
}

/// One destination, for the names used in this run: a name given for a host behind one jump host is never offered for
/// the same address behind another, or on another port.
pub(crate) type Dest = (String, u16, Option<String>);

pub(crate) fn dest(t: &crate::connect::SshTarget) -> Dest {
    (
        t.host.to_ascii_lowercase(),
        t.port.unwrap_or(22),
        t.jump.clone(),
    )
}

/// A tab of a session that asks keeps the name it was opened with: reconnecting and duplicating it neither ask again
/// nor see another destination because the session's own Username differs. Host, port and jump host still count.
pub(crate) fn keep_name(
    e: &myxterm_sessions::Entry,
    current: &crate::connect::SshTarget,
    now: &mut crate::connect::SshTarget,
) {
    if e.ssh.ask_sign_in {
        now.user = current.user.clone();
    }
}

/// Names that signed in during this run. Memory only.
#[derive(Default)]
pub(crate) struct Names(Vec<(Dest, String)>);

const MAX_NAMES: usize = 200;

impl Names {
    pub fn get(&self, d: &Dest) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == d).map(|(_, n)| n.as_str())
    }

    pub fn put(&mut self, d: Dest, name: String) {
        self.0.retain(|(k, _)| *k != d);
        if self.0.len() >= MAX_NAMES {
            self.0.remove(0);
        }
        self.0.push((d, name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_suggestion_is_never_taken_on_prod() {
        let s = |prod, builtin, own, last, local| suggest(prod, builtin, own, last, local);
        assert_eq!(
            s(true, true, Some("root"), Some("a"), Some("me")),
            Suggest::Must
        );
        let name = |n: &str| Suggest::Name(n.into());
        assert_eq!(
            s(false, true, Some("root"), Some("a"), Some("me")),
            name("root")
        );
        assert_eq!(s(false, true, None, Some("a"), Some("me")), name("a"));
        assert_eq!(s(false, true, None, None, Some("me")), name("me"));
        assert_eq!(s(false, false, None, None, Some("me")), Suggest::OpenSsh);
        assert_eq!(
            s(false, true, None, None, Some("Jane Doe")),
            Suggest::Must,
            "a local name SSH can't carry isn't offered"
        );
        assert!(answer("", &Suggest::Must).is_err());
        assert_eq!(answer(" ", &name("me")), Ok(Some("me".into())));
        assert_eq!(answer("", &Suggest::OpenSsh), Ok(None));
        assert_eq!(answer(" bob ", &name("me")), Ok(Some("bob".into())));
        for bad in ["-oProxyCommand=x", "a b", "a;b"] {
            assert!(answer(bad, &name("me")).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_typing_burst_never_reaches_the_field() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut g = BurstGuard::new(t0);
        // Typed on after Enter: starts inside the grace and goes on past it, its own Enter included.
        for i in 0..10u64 {
            assert!(!g.key(ms(100 + i * 120), "r", false));
        }
        assert!(!g.key(ms(1300), "enter", false));
        assert!(g.paused);
        assert!(!g.key(ms(1900), "enter", true), "held Enter");
        assert!(g.key(ms(2500), "b", false));
        assert!(!g.paused);
        assert!(
            g.key(ms(2550), "o", false),
            "open now: normal typing goes in"
        );
        assert!(!g.key(ms(2600), "enter", true));
        assert!(g.key(ms(2700), "enter", false));
        assert!(!BurstGuard::new(t0).click(ms(100)));
    }

    #[test]
    fn a_name_belongs_to_one_destination() {
        let t = |h: &str, p, j: Option<&str>| crate::connect::SshTarget {
            host: h.into(),
            port: p,
            jump: j.map(str::to_string),
            ..Default::default()
        };
        let mut n = Names::default();
        n.put(dest(&t("DB1", None, None)), "bob".into());
        assert_eq!(n.get(&dest(&t("db1", Some(22), None))), Some("bob"));
        assert_eq!(n.get(&dest(&t("db1", Some(2222), None))), None);
        assert_eq!(n.get(&dest(&t("db1", None, Some("gw")))), None);
        for i in 0..MAX_NAMES + 5 {
            n.put(dest(&t(&format!("h{i}"), None, None)), "x".into());
        }
        assert_eq!(n.0.len(), MAX_NAMES);
    }
}
