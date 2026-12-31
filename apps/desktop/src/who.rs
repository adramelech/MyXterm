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
        // Never repeats what was typed: it may be a password that was meant for another field.
        return Err(tr!("That can't be a user name.").into());
    }
    Ok(Some(t.to_string()))
}

/// Keeps input meant for a shell out of the name field: people press Enter on a host and go on typing or pasting. The
/// field takes nothing until the card has been up, and nothing has been typed or pasted, for [`TYPE_AHEAD_GRACE`].
#[derive(Debug, Clone)]
pub(crate) struct BurstGuard {
    shown_at: Instant,
    last_input: Option<Instant>,
    open: bool,
    /// Something was held back: the card says typing was paused.
    pub paused: bool,
}

impl BurstGuard {
    pub fn new(now: Instant) -> BurstGuard {
        BurstGuard {
            shown_at: now,
            last_input: None,
            open: false,
            paused: false,
        }
    }

    fn quiet(&self, now: Instant) -> bool {
        let since = |t: Instant| now.saturating_duration_since(t) >= TYPE_AHEAD_GRACE;
        since(self.shown_at) && self.last_input.is_none_or(since)
    }

    /// Whether a key or a text (typed, pasted, composed) is let in now.
    pub fn lets_in(&mut self, now: Instant) -> bool {
        if !self.open && !self.quiet(now) {
            self.last_input = Some(now);
            self.paused = true;
            return false;
        }
        self.open = true;
        self.paused = false;
        true
    }

    /// Whether a key-down without Cmd / Ctrl reaches the card. A held Enter never does.
    pub fn key(&mut self, now: Instant, key: &str, held: bool) -> bool {
        if held && !self.open {
            self.last_input = Some(now);
            self.paused = true;
            return false;
        }
        self.lets_in(now) && !(held && matches!(key, "enter" | "space" | "escape"))
    }

    /// A key-down with Cmd or Ctrl: it goes its way, but what follows it at once is still the same burst.
    pub fn chord(&mut self, now: Instant) {
        if !self.open {
            self.last_input = Some(now);
        }
    }

    /// Whether a mouse click on Connect may act: the card may have appeared under a click aimed elsewhere.
    pub fn click(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.shown_at) >= TYPE_AHEAD_GRACE
    }
}

/// One destination, for the names used in this run: a name given for a host behind one jump host is never offered for
/// the same address behind another, behind another proxy, or on another port.
pub(crate) type Dest = (String, u16, Option<String>, String);

pub(crate) fn dest(t: &crate::connect::SshTarget) -> Dest {
    (
        t.host.to_ascii_lowercase(),
        t.port.unwrap_or(22),
        t.jump.clone(),
        format!("{:?} {:?}", t.options.proxy, t.options.proxy_command),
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
            let e = answer(bad, &name("me")).unwrap_err();
            assert!(!e.contains(bad), "not repeated: {e}");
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

        // A paste inside the grace and the Enter after it (review R2 M1); one on a quiet card goes in.
        let mut g = BurstGuard::new(t0);
        assert!(!g.lets_in(ms(400)));
        assert!(!g.key(ms(700), "enter", false));
        let mut g = BurstGuard::new(t0);
        assert!(g.lets_in(ms(600)) && g.key(ms(650), "enter", false));
        // Ctrl+C for the shell, then its next command.
        let mut g = BurstGuard::new(t0);
        g.chord(ms(450));
        assert!(!g.key(ms(600), "l", false));
    }

    /// Whoever connects a saved session without a person there must refuse one that asks (review R2 S7). A new caller
    /// of these two functions fails here until it is on the list with its refusal.
    #[test]
    fn every_caller_that_resolves_a_session_knows_about_asking() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let known = [
            // Asks, on the tab's card.
            ("apps/desktop/src/workspace.rs", "ssh.ask_sign_in"),
            // Shows and checks a target; connects to nothing.
            ("apps/desktop/src/session_editor.rs", "ask_sign_in"),
            // Refuse.
            ("apps/desktop/src/run_on.rs", "asks_each_time(e)"),
            ("apps/desktop/src/agents_profiles.rs", "asks_each_time(e)"),
            ("apps/desktop/src/remote_desktop.rs", "asks_each_time(via)"),
            ("apps/desktop/src/telnet_via.rs", "asks_each_time(v)"),
            ("apps/desktop/src/ssh_tab.rs", "asks_each_time(e)"),
            ("apps/desktop/src/vnc_view.rs", "v.ssh.ask_sign_in"),
            ("crates/tunnels/src/lib.rs", "e.ssh.ask_sign_in"),
            // Defines it; and tests only.
            ("apps/desktop/src/connect.rs", "fn asks_each_time"),
            ("apps/desktop/src/reconnect.rs", "mod tests"),
            ("apps/desktop/src/sync_page_tests.rs", "in_profile"),
            ("apps/desktop/src/teams_tests.rs", "in_profile"),
            ("apps/desktop/src/who.rs", ""),
        ];
        let calls = ["connect::from_entry", "SshVia::from_entry"];
        let mut found = Vec::new();
        for dir in ["apps/desktop/src", "crates/tunnels/src", "crates/vnc/src"] {
            let files = std::fs::read_dir(root.join(dir)).expect(dir);
            for f in files.map(|f| f.expect("entry").path()) {
                if f.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&f).expect("read");
                if calls.iter().any(|c| text.contains(c)) {
                    let name = f.file_name().expect("name").to_string_lossy();
                    found.push((format!("{dir}/{name}"), text));
                }
            }
        }
        assert!(found.len() >= 8, "{}", found.len());
        for (file, text) in found {
            let refusal = known.iter().find(|(f, _)| *f == file);
            let (_, refusal) = refusal.unwrap_or_else(|| panic!("{file} is new here"));
            assert!(text.contains(refusal), "{file} lost `{refusal}`");
        }
    }

    /// The source without its test modules, wherever they stand. rustfmt closes each with a brace at the start of a line.
    fn without_tests(text: &str) -> String {
        let (mut out, mut inside, mut test) = (String::new(), false, false);
        for l in text.lines() {
            if inside {
                inside = l != "}";
                continue;
            }
            let module = l.starts_with("mod ") || l.starts_with("pub(") && l.contains(") mod ");
            inside = test && module && l.ends_with('{');
            // More attributes may stand between.
            test = l.starts_with("#[") && (test || l.starts_with("#[cfg(") && l.contains("test"));
            if !inside {
                out += l;
                out.push('\n');
            }
        }
        out
    }

    /// Whatever starts a connection, a program or a tab with one is on this list with the reason why no session of a team opens
    /// there unasked (TEAM-001, REG-294). A new file fails here until somebody has thought about it. The functions that read
    /// where a saved session leads (the test above) refuse one nobody has opened yet by themselves.
    #[test]
    fn every_way_to_a_host_knows_about_team_sessions() {
        let known = [
            // Ask before a saved session opens.
            ("workspace.rs", "self.team_question("),
            ("workspaces_view.rs", "self.team_question("),
            // Files only: every such tab starts as a cold one.
            ("ssh_files.rs", "self.connect_cold("),
            // Every pane with the system's ssh starts here, tmux tabs and reconnects too.
            ("terminal_view.rs", "teams_gate::question("),
            // On the connection of a pane that is open already, with its target.
            ("containers_view.rs", "self.container_target("),
            ("tmux_view.rs", "self.open_ssh_with(target, session, shared"),
            ("tmux_tabs.rs", "g.target.clone()"),
            ("monitor.rs", "link.open_exec("),
            // A tab's connection, or a sign-in of its own through the plan of "Run on hosts", which leaves such sessions out.
            ("board_view.rs", "run_on::resolve_all("),
            ("nettools_capture.rs", "link.open_exec_with_errors("),
            // Kubernetes: this computer's kubectl, or a pane's connection. No session of a team is one of a cluster.
            ("kube_view.rs", "ws.open_container(&view"),
            // Programs of this computer.
            ("external_tools.rs", "Identity::Local"),
            ("folder_menu.rs", "Identity::Local"),
            // An address the person typed or picked from a list. Its saved sessions go through `open_entry`, which asks.
            ("who_view.rs", "fn open_quick("),
            ("tailnet_view.rs", "ws.open_entry(&e"),
            ("virt_view.rs", "ws.open_entry(&e"),
        ];
        // l10n: not-ui function names
        let calls = [
            "open_terminal(",
            "open_stream(",
            "open_ssh(",
            "open_ssh_with(",
            "ssh_pane(",
            "ssh_pane_with(",
            "ssh_view(",
            "open_quick(",
            "open_prefilled(",
            "open_entry_ready(",
            "open_exec(",
            "open_exec_with_errors(",
            "open_container(",
        ];
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = 0;
        for f in std::fs::read_dir(src).expect("src") {
            let f = f.expect("entry").path();
            let name = f.file_name().expect("name").to_string_lossy().into_owned();
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&f).expect("read");
            let code = without_tests(&text);
            let mut lines = code.lines().map(str::trim_start);
            if !lines.any(|l| !l.starts_with("//") && calls.iter().any(|c| l.contains(c))) {
                continue;
            }
            found += 1;
            let how = known.iter().find(|(f, _)| *f == name);
            let (_, how) = how.unwrap_or_else(|| panic!("{name} is a new way to a host"));
            assert!(code.contains(how), "{name} lost `{how}`");
        }
        assert_eq!(found, known.len());
        // A port that a scan found opens as a typed address: no id of a saved session goes with it.
        let scan = include_str!("nettools_scan.rs");
        let scan = without_tests(scan);
        assert!(!scan.contains("entry_by_id") && !scan.contains("saved_entries"));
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
        let mut proxied = t("db1", None, None);
        proxied.options.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert_eq!(n.get(&dest(&proxied)), None);
        for i in 0..MAX_NAMES + 5 {
            n.put(dest(&t(&format!("h{i}"), None, None)), "x".into());
        }
        assert_eq!(n.0.len(), MAX_NAMES);
    }
}
