//! A saved session's own port forwards (issue #335, phase 1; design docs/design/SESSION_FORWARDS.md). Which rules a
//! new tab runs, and what it says about the rest, is decided here (pure, tested); the workspace applies it.
//!
//! - **One owner:** the first live tab of the session runs them; any other tab (second tab, split) runs none and says
//!   where they are. The Files connection never runs forwards.
//! - **Network listeners need consent on this machine:** a rule whose bind isn't loopback runs only if the user
//!   allowed it in the session editor here (`forward-consent.toml`, never the session file), so an imported, shared
//!   or restored file never opens a LAN listener by itself.
//! - **PROD:** network listeners of a PROD session wait for a confirmation once per app run (tab menu > Forwards).

use myxterm_l10n::{tr, trn};
use myxterm_sessions::SessionForward;
use myxterm_sshterm::NoteLevel;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// What a new tab of a session does about the session's forwards.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The rules this tab runs.
    pub run: Vec<SessionForward>,
    /// This tab owns the session's forwards (even if some of them can't run).
    pub owns: bool,
    /// Network rules of a PROD session waiting for "Allow network listeners".
    pub waiting: usize,
    pub notes: Vec<(NoteLevel, String)>,
}

/// Decides a new tab's forwards. `owner`: the label of another live tab that already runs them.
pub(crate) fn plan(
    forwards: &[SessionForward],
    session: &str,
    owner: Option<&str>,
    consent: &Consent,
    prod: bool,
    prod_allowed: bool,
) -> Plan {
    let mut p = Plan::default();
    if forwards.is_empty() {
        return p;
    }
    if let Some(tab) = owner {
        p.notes.push((
            NoteLevel::Info,
            tr!(
                "This session's forwards run in the tab \"{tab}\"; this tab runs none.",
                tab = tab
            ),
        ));
        return p;
    }
    p.owns = true;
    // Checked as if every network rule were allowed: a network bind without consent is "off", not invalid.
    let as_allowed: Vec<SessionForward> = forwards
        .iter()
        .map(|f| SessionForward {
            network: true,
            ..f.clone()
        })
        .collect();
    if let Err(e) = myxterm_sessions::validate_forwards(&as_allowed) {
        p.notes.push((
            NoteLevel::Warn,
            tr!(
                "This session's forwards weren't started: {e}. Fix them in Edit session > Advanced SSH > Forwards.",
                e = e
            ),
        ));
        return p;
    }
    for f in forwards {
        if f.listens_on_network() && !(f.network && consent.allows(&f.consent_key(session))) {
            p.notes.push((
                NoteLevel::Warn,
                tr!(
                    safety,
                    "Forward {label} would accept connections from the network. It stays off until you allow that on this computer in Edit session > Advanced SSH > Forwards (an imported or shared session never allows it by itself).",
                    label = f.label()
                ),
            ));
        } else if f.listens_on_network() && prod && !prod_allowed {
            p.waiting += 1;
        } else {
            p.run.push(f.clone());
        }
    }
    if p.waiting > 0 {
        p.notes.push((
            NoteLevel::Warn,
            trn!(
                safety,
                n = p.waiting,
                one = "PROD session: {n} forward would accept connections from the network. It stays off until you allow it for this app run in the tab menu > Forwards; it then starts at the next connection.",
                other = "PROD session: {n} forwards would accept connections from the network. They stay off until you allow them for this app run in the tab menu > Forwards; they then start at the next connection."
            ),
        ));
    }
    p
}

/// Network listeners the user allowed on this machine (`forward-consent.toml` in MyXterm's config folder): keys
/// from [`SessionForward::consent_key`].
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Consent {
    #[serde(default)]
    allowed: BTreeSet<String>,
}

/// Most consent records kept (one per network rule; far above any real use).
const MAX_CONSENT: usize = 4096;

impl Consent {
    fn path() -> Option<PathBuf> {
        myxterm_paths::config_dir().map(|d| d.join("forward-consent.toml"))
    }

    /// The file's records; nothing (no network listener allowed) when it is missing or unreadable.
    pub fn load() -> Consent {
        Self::path()
            .and_then(|p| myxterm_paths::store::read(&p).ok().flatten())
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn allows(&self, key: &str) -> bool {
        self.allowed.contains(key)
    }

    /// Records the network rules of session `id` as the editor saved them: ticked ones allowed, the session's other
    /// records dropped. Returns whether anything changed.
    pub fn set_session(&mut self, id: &str, forwards: &[SessionForward]) -> bool {
        let before = self.allowed.clone();
        let prefix = format!("{id}|");
        self.allowed.retain(|k| !k.starts_with(&prefix));
        for f in forwards
            .iter()
            .filter(|f| f.network && f.listens_on_network())
        {
            if self.allowed.len() < MAX_CONSENT {
                self.allowed.insert(f.consent_key(id));
            }
        }
        self.allowed != before
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path().ok_or("no config folder")?; // l10n: not-ui error text for logs
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            myxterm_paths::store::ensure_private_dir(dir).map_err(|e| e.to_string())?;
        }
        myxterm_paths::store::write_atomic(&path, text.as_bytes(), false).map_err(|e| e.to_string())
    }
}

/// What the menu calls a forward: its saved label, or "SOCKS proxy (this tab)" for the temporary proxy.
pub(crate) fn forward_label(s: &myxterm_sshterm::ForwardStatus) -> String {
    if s.proxy {
        tr!(ctx = "tab menu", "SOCKS proxy (this tab)").into()
    } else {
        s.rule.label.clone()
    }
}

/// Where a forward listens, for reading (Fable M11: made here from the typed value).
pub(crate) fn listening_text(l: &myxterm_sshterm::Listening) -> String {
    use myxterm_sshterm::Listening;
    match l {
        Listening::Local(a) | Listening::Socks(a) => a.to_string(),
        Listening::Remote { bind, port } => tr!(
            ctx = "tab menu",
            "port {port} on the server ({bind})",
            port = port,
            bind = bind
        ),
    }
}

/// What Copy offers for a listening forward: the row's label and the clipboard text (Fable M11). An address on this
/// computer is copied as bound, a wildcard as the loopback of its family (never `localhost`); a remote forward copies
/// only its port number, since whether the server listens beyond its loopback is its own setting.
pub(crate) fn copy_offer(l: &myxterm_sshterm::Listening) -> (String, String) {
    use myxterm_sshterm::Listening;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    match l {
        Listening::Local(a) | Listening::Socks(a) => {
            let at = if a.ip().is_unspecified() {
                let ip = match a.ip() {
                    IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
                    IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
                };
                SocketAddr::new(ip, a.port())
            } else {
                *a
            };
            let text = at.to_string();
            (
                tr!(ctx = "tab menu", "Copy {address}", address = text),
                text,
            )
        }
        Listening::Remote { port, .. } => (
            tr!(
                ctx = "tab menu",
                "Copy port {port} (on the server)",
                port = port
            ),
            port.to_string(),
        ),
    }
}

/// The tab menu's line for a forward: its label and its state.
pub(crate) fn status_line(s: &myxterm_sshterm::ForwardStatus) -> String {
    use myxterm_sshterm::ForwardState;
    let label = forward_label(s);
    match &s.state {
        ForwardState::Starting => tr!(ctx = "tab menu", "{label} · starting", label = label),
        ForwardState::Listening(at) => tr!(
            ctx = "tab menu",
            "{label} · listening on {at}",
            label = label,
            at = listening_text(at)
        ),
        ForwardState::Stopping => tr!(ctx = "tab menu", "{label} · stopping", label = label),
        ForwardState::Stopped { unconfirmed: false } => {
            tr!(ctx = "tab menu", "{label} · stopped", label = label)
        }
        ForwardState::Stopped { unconfirmed: true } => tr!(
            ctx = "tab menu",
            "{label} · stopped here (the server didn't confirm)",
            label = label
        ),
        ForwardState::Failed(e) => {
            tr!(
                ctx = "tab menu",
                "{label} · failed: {e}",
                label = label,
                e = e
            )
        }
    }
}

/// A forward's line once its connection has ended (Fable M7): nothing runs and nothing can be done.
pub(crate) fn ended_line(s: &myxterm_sshterm::ForwardStatus) -> String {
    tr!(
        ctx = "tab menu",
        "{label} · not running (the connection has ended)",
        label = forward_label(s)
    )
}

/// The identity strip's exposure plate (issue #335): the LAN listeners that are up (Fable M11: never a remote rule)
/// and the tab's SOCKS proxy while it is up (Fable M10), in text, with a tooltip that says what each means.
pub(crate) fn exposure_mark(
    binds: &[String],
    proxy: Option<std::net::SocketAddr>,
    host: &str,
) -> Option<(String, String)> {
    let lan = lan_mark(binds, false);
    let socks = proxy.map(|a| {
        (
            format!("SOCKS :{}", a.port()),
            tr!(
                safety,
                "A SOCKS proxy is open on this computer at {address}: programs here can reach the network behind {host} through it. Stop it in the tab menu > Forwards.",
                address = a,
                host = host
            )
            .to_string(),
        )
    });
    match (lan, socks) {
        (None, None) => None,
        (Some(m), None) | (None, Some(m)) => Some(m),
        (Some((l1, t1)), Some((l2, t2))) => Some((format!("{l1} · {l2}"), format!("{t1}\n{t2}"))),
    }
}

/// The identity strip's LAN mark: `LAN :8080`, or `LAN ×3`, and the tooltip listing the binds.
pub(crate) fn lan_mark(binds: &[String], requested: bool) -> Option<(String, String)> {
    let first = binds.first()?;
    let label = if binds.len() == 1 {
        format!("LAN :{}", first.rsplit(':').next().unwrap_or(first))
    } else {
        format!("LAN ×{}", binds.len())
    };
    let list = binds.join(", ");
    let tip = if requested {
        tr!(
            safety,
            "Accepts connections from the network (requested from system OpenSSH, which doesn't report whether it is listening): {binds}. Forwards are in the tab menu.",
            binds = list
        )
    } else {
        tr!(
            safety,
            "Accepts connections from the network (listening): {binds}. Forwards are in the tab menu.",
            binds = list
        )
    };
    Some((label, tip))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Vec<SessionForward> {
        myxterm_sessions::parse_forward_lines(text).unwrap()
    }

    /// M6.5: a second tab of the session runs none and says where they are.
    #[test]
    fn only_the_first_tab_runs_the_forwards() {
        let f = rules("L 8080 db:5432");
        let c = Consent::default();
        let first = plan(&f, "s", None, &c, false, false);
        assert!(first.owns);
        assert_eq!(first.run, f);
        assert!(first.notes.is_empty());
        let second = plan(&f, "s", Some("db-1"), &c, false, false);
        assert!(!second.owns && second.run.is_empty());
        assert!(second.notes[0].1.contains("run in the tab \"db-1\""));
        assert_eq!(plan(&[], "s", None, &c, true, false), Plan::default());
    }

    /// M6.3: a network rule runs only with this machine's consent (an imported or shared file brings none).
    #[test]
    fn a_network_listener_needs_consent_on_this_machine() {
        let mut f = rules("L 0.0.0.0:8080 web:80\nD 1080");
        f[0].network = true;
        let mut c = Consent::default();
        let p = plan(&f, "s", None, &c, false, false);
        assert_eq!(p.run, vec![f[1].clone()], "only the loopback one");
        assert!(p.notes[0].1.contains("allow that on this computer"));
        assert!(c.set_session("s", &f));
        assert!(!c.set_session("s", &f), "no change");
        assert_eq!(plan(&f, "s", None, &c, false, false).run, f);
        // Another session's consent is not this one's.
        assert!(plan(&f, "t", None, &c, false, false).run.len() == 1);
        // Unticked in the editor: the record goes.
        f[0].network = false;
        assert!(c.set_session("s", &f));
        assert!(!c.allows("s|L|0.0.0.0|8080"));
        let text = toml::to_string(&c).unwrap();
        assert_eq!(toml::from_str::<Consent>(&text).unwrap(), c);
    }

    /// M6.7: PROD network listeners wait for "Allow" once per app run; loopback ones start at once.
    #[test]
    fn prod_network_listeners_wait_for_confirmation() {
        let mut f = rules("R 0.0.0.0:9000 localhost:3000\nL 8080 db:5432");
        f[0].network = true;
        let mut c = Consent::default();
        c.set_session("p", &f);
        let p = plan(&f, "p", None, &c, true, false);
        assert_eq!((p.waiting, p.run.len()), (1, 1));
        assert!(p.notes[0].1.contains("PROD") && p.notes[0].1.contains("tab menu > Forwards"));
        assert_eq!(plan(&f, "p", None, &c, true, true).run, f);
    }

    /// Invalid rules (a hand-edited file) start nothing and say so; a network bind without its tick is only off.
    #[test]
    fn invalid_forwards_start_nothing() {
        let f = rules("L 80 a:1\nD 80");
        let p = plan(&f, "s", None, &Consent::default(), false, false);
        assert!(p.owns && p.run.is_empty());
        assert!(p.notes[0].1.contains("weren't started") && p.notes[0].1.contains("twice"));
        let f = rules("L 0.0.0.0:8080 web:80\nD 1080");
        let p = plan(&f, "s", None, &Consent::default(), false, false);
        assert_eq!(p.run, vec![f[1].clone()]);
    }

    /// Fable M11: Copy never offers a wildcard or `localhost`; a remote forward offers its port number only.
    #[test]
    fn copy_offers_a_typed_address_or_the_port() {
        use myxterm_sshterm::Listening;
        let at = |s: &str| s.parse::<std::net::SocketAddr>().unwrap();
        assert_eq!(
            copy_offer(&Listening::Local(at("0.0.0.0:8080"))).1,
            "127.0.0.1:8080"
        );
        assert_eq!(
            copy_offer(&Listening::Local(at("[::]:8080"))).1,
            "[::1]:8080"
        );
        assert_eq!(
            copy_offer(&Listening::Socks(at("127.0.0.1:53211"))).1,
            "127.0.0.1:53211"
        );
        let (label, text) = copy_offer(&Listening::Local(at("192.168.1.5:80")));
        assert_eq!(text, "192.168.1.5:80");
        assert!(
            label.contains("192.168.1.5:80"),
            "the row says what it copies"
        );
        let (label, text) = copy_offer(&Listening::Remote {
            bind: "0.0.0.0".into(),
            port: 9000,
        });
        assert_eq!(text, "9000");
        assert!(label.contains("on the server"));
    }

    /// Fable M10, M11: the SOCKS proxy has its own plate (never "(SOCKS)" in the LAN one); both show together.
    #[test]
    fn the_strip_shows_the_proxy_and_the_lan_listeners() {
        let p = "127.0.0.1:53211".parse().ok();
        assert_eq!(exposure_mark(&[], None, "db"), None);
        let (l, tip) = exposure_mark(&[], p, "db").unwrap();
        assert_eq!(l, "SOCKS :53211");
        assert!(tip.contains("db") && tip.contains("127.0.0.1:53211"));
        let (l, _) = exposure_mark(&["0.0.0.0:8080".into()], p, "db").unwrap();
        assert_eq!(l, "LAN :8080 · SOCKS :53211");
        let (l, _) = exposure_mark(&["0.0.0.0:8080".into()], None, "db").unwrap();
        assert!(!l.contains("SOCKS"));
    }

    #[test]
    fn the_lan_mark_names_the_port_or_the_count() {
        assert_eq!(lan_mark(&[], false), None);
        let (l, tip) = lan_mark(&["0.0.0.0:8080".into()], false).unwrap();
        assert_eq!(l, "LAN :8080");
        assert!(tip.contains("0.0.0.0:8080") && tip.contains("listening"));
        let (l, tip) = lan_mark(&["a:1".into(), "b:2".into(), "c:3".into()], true).unwrap();
        assert_eq!(l, "LAN ×3");
        assert!(tip.contains("system OpenSSH"));
    }
}
