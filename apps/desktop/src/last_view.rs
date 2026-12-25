//! When a saved session was last used and how it went (SESS-112), in the tooltip of its row. The rules and the text form
//! are in `myxterm_sessions::last`; this is where the panes tell it and where the file is.

use super::*;
use myxterm_sessions::last::{Connections, Last, Outcome};
use std::collections::HashMap;
use std::time::Duration;

/// In the config folder. View state only: ids, times and a word.
const FILE: &str = "last-connections.toml";
/// Several sessions opened at once are one write.
const WRITE_DELAY: Duration = Duration::from_secs(1);

/// What a tab says about its connection now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkNow {
    /// Not connected, connecting, or ended by the user.
    Quiet,
    Up,
    /// Ended by an error.
    Broken,
}

pub(crate) struct LastUse {
    path: Option<std::path::PathBuf>,
    list: Connections,
    /// The attempt of each pane that was written down (its sign-in part is new for each attempt), with the result.
    noted: HashMap<gpui::EntityId, (gpui::EntityId, Outcome)>,
    write: Option<gpui::Task<()>>,
}

fn read(path: &std::path::Path) -> Connections {
    let bytes = myxterm_paths::store::read(path).ok().flatten();
    Connections::parse(&String::from_utf8_lossy(&bytes.unwrap_or_default()))
}

fn save(path: &std::path::Path, list: &Connections) {
    // Nothing depends on this file: a folder that can't be written says so where it matters (the sessions file).
    if myxterm_paths::ensure_writable().is_ok() {
        let _ = myxterm_paths::store::write_atomic(path, list.to_text().as_bytes(), false);
    }
}

impl LastUse {
    pub(super) fn new() -> LastUse {
        let path = (std::env::var_os("MYXTERM_DEMO").is_none())
            .then(|| myxterm_paths::config_dir().map(|d| d.join(FILE)))
            .flatten();
        LastUse {
            list: path.as_deref().map(read).unwrap_or_default(),
            path,
            noted: HashMap::new(),
            write: None,
        }
    }

    /// The words for the row's tooltip.
    pub(super) fn row(&self, id: &str) -> Option<String> {
        self.list
            .get(id)
            .map(|l| words(l, &jiff::ZonedDateTime::now()))
    }
}

/// "10:42" today, "2026-12-24 10:42" on another day.
fn time_text(at: u64, now: &jiff::ZonedDateTime) -> String {
    let Some(t) = i64::try_from(at)
        .ok()
        .and_then(|s| jiff::Timestamp::from_second(s).ok())
    else {
        return String::new();
    };
    let t = t.to_zoned_datetime(now.time_zone().clone());
    let format = if t.date() == now.date() {
        "%H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    t.strftime(format).to_string()
}

fn words(l: &Last, now: &jiff::ZonedDateTime) -> String {
    let time = time_text(l.at, now);
    let last = match l.how {
        Outcome::Connected => return tr!("last connected {time}", time = time),
        Outcome::Opened => tr!("last opened {time}", time = time),
        Outcome::HostKey => tr!("last try {time}: stopped at the server's key", time = time),
        Outcome::SignIn => tr!("last try {time}: sign-in failed", time = time),
        Outcome::Unreachable => tr!("last try {time}: the server wasn't reached", time = time),
        Outcome::Failed => tr!("last try {time}: no connection", time = time),
    };
    match l.connected {
        Some(t) => format!(
            "{last}  ·  {}",
            tr!("last connected {time}", time = time_text(t, now))
        ),
        None => last,
    }
}

/// How an attempt of the built-in engine ended, for the list. `None`: the user ended it.
pub(crate) fn outcome_of(f: &myxterm_sshterm::Failure) -> Option<Outcome> {
    use myxterm_ssh::ErrorKind as K;
    match f {
        myxterm_sshterm::Failure::HostKey { .. } => Some(Outcome::HostKey),
        myxterm_sshterm::Failure::Other {
            unreachable: true, ..
        } => Some(Outcome::Unreachable),
        myxterm_sshterm::Failure::Other { kind, .. } => match kind {
            K::Cancelled => None,
            K::HostKey => Some(Outcome::HostKey),
            K::Auth => Some(Outcome::SignIn),
            K::Config | K::Network | K::Protocol | K::Channel => Some(Outcome::Failed),
        },
    }
}

impl Workspace {
    /// Session `id` was used now. Only sessions of the sessions file are kept.
    pub(super) fn note_last(&mut self, id: &str, how: Outcome, cx: &mut Context<Self>) {
        let saved = self.store.as_ref().and_then(|s| s.get(id));
        if saved.is_none_or(|e| e.kind == Kind::Local) {
            return;
        }
        let now = jiff::Timestamp::now().as_second().max(0) as u64;
        self.last.list.note(id, now, how);
        if self.last.write.is_none() && self.last.path.is_some() {
            self.last.write = Some(cx.spawn(async move |ws, cx| {
                cx.background_executor().timer(WRITE_DELAY).await;
                let Ok(Some((path, list))) = ws.update(cx, |ws, _| ws.last_to_write()) else {
                    return;
                };
                cx.background_spawn(async move { save(&path, &list) }).await;
            }));
        }
        cx.notify();
    }

    fn last_to_write(&mut self) -> Option<(std::path::PathBuf, Connections)> {
        self.last.write.take()?.detach();
        let path = self.last.path.clone()?;
        // Another window of the program may have written since.
        self.last.list.merge(read(&path));
        if let Some(store) = &self.store {
            self.last.list.prune(|id| store.get(id).is_some());
        }
        Some((path, self.last.list.clone()))
    }

    /// At the end of the run: what still waits to be written.
    pub(super) fn flush_last(&mut self) {
        if let Some((path, list)) = self.last_to_write() {
            save(&path, &list);
        }
    }

    /// A terminal pane signed in, failed or ended. Each attempt is written down once.
    pub(super) fn note_last_of(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some((attempt, how)) = view.read(cx).attempt_outcome(cx) else {
            return;
        };
        if self.last.noted.get(&view.entity_id()) == Some(&(attempt, how)) {
            return;
        }
        let Some(id) = self.tab_of_view(view).and_then(|i| match &self.tabs[i] {
            Tab::Terminal(t) => {
                (t.panes.iter().find(|p| p.view == *view)).and_then(|p| p.session.clone())
            }
            _ => None,
        }) else {
            return;
        };
        self.last.noted.insert(view.entity_id(), (attempt, how));
        self.last.noted.retain(|v, _| {
            *v == view.entity_id() || self.tabs.iter().any(|t| {
            matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| p.view.entity_id() == *v))
        })
        });
        self.note_last(&id, how, cx);
    }

    /// Watches a remote desktop tab: up, or ended by an error before it was up.
    pub(super) fn watch_last<V: 'static>(
        &self,
        view: &Entity<V>,
        id: &str,
        now: impl Fn(&V) -> LinkNow + 'static,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let (id, mut was) = (id.to_owned(), LinkNow::Quiet);
        cx.observe(view, move |ws, v, cx| {
            let is = now(v.read(cx));
            let before = std::mem::replace(&mut was, is);
            match (before, is) {
                (LinkNow::Quiet | LinkNow::Broken, LinkNow::Up) => {
                    ws.note_last(&id, Outcome::Connected, cx)
                }
                (LinkNow::Quiet, LinkNow::Broken) => ws.note_last(&id, Outcome::Failed, cx),
                _ => {}
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_name_the_day_only_when_it_is_another_one() {
        let now: jiff::ZonedDateTime = "2026-12-25T23:00[UTC]".parse().expect("time");
        let at = |t: &str| {
            t.parse::<jiff::ZonedDateTime>()
                .expect("time")
                .timestamp()
                .as_second() as u64
        };
        let (today, before) = (at("2026-12-25T10:42[UTC]"), at("2026-12-24T09:05[UTC]"));
        let w = |at, how, connected| words(&Last { at, how, connected }, &now);
        assert_eq!(
            w(today, Outcome::Connected, Some(today)),
            "last connected 10:42"
        );
        assert_eq!(
            w(before, Outcome::Opened, None),
            "last opened 2026-12-24 09:05"
        );
        assert_eq!(
            w(today, Outcome::SignIn, Some(before)),
            "last try 10:42: sign-in failed  ·  last connected 2026-12-24 09:05"
        );
    }

    #[test]
    fn a_cancelled_attempt_is_no_result() {
        let f = |kind, unreachable| myxterm_sshterm::Failure::Other {
            message: "x".into(),
            kind,
            unreachable,
            agent_waiting: false,
        };
        use myxterm_ssh::ErrorKind as K;
        assert_eq!(outcome_of(&f(K::Cancelled, false)), None);
        assert_eq!(outcome_of(&f(K::Auth, false)), Some(Outcome::SignIn));
        assert_eq!(outcome_of(&f(K::Network, true)), Some(Outcome::Unreachable));
        assert_eq!(outcome_of(&f(K::Protocol, false)), Some(Outcome::Failed));
    }

    /// Only sessions of the sessions file, at once in the tree, after a moment in the file, without host or user.
    #[test]
    fn a_used_session_is_remembered() {
        super::hosts_ui_tests::in_profile("workspace::last_view::tests::remembered_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_used_session_is_remembered"]
    fn remembered_child(cx: &mut gpui::TestAppContext) {
        let (ws, cx) = super::hosts_ui_tests::open(cx, 1);
        let id = ws.update(cx, |ws, cx| {
            let e = myxterm_sessions::entry("db", "db.example.test", Some("ops"), None);
            let id = (ws.store.as_mut().expect("store")).add(e).expect("add");
            ws.note_last(&id, Outcome::Opened, cx);
            ws.note_last(&id, Outcome::Connected, cx);
            ws.note_last("nobody", Outcome::Connected, cx);
            assert!(
                ws.last
                    .row(&id)
                    .expect("row")
                    .starts_with("last connected ")
            );
            assert_eq!(ws.last.row("nobody"), None);
            id
        });
        let path = myxterm_paths::config_dir().expect("profile").join(FILE);
        assert!(!path.exists(), "several at once are one write");
        cx.executor().advance_clock(WRITE_DELAY * 2);
        cx.run_until_parked();
        let text = std::fs::read_to_string(&path).expect("written");
        assert!(
            text.contains(&id) && !text.contains("example") && !text.contains("ops"),
            "{text}"
        );
        assert_eq!(
            LastUse::new().row(&id),
            ws.read_with(cx, |ws, _| ws.last.row(&id))
        );
        // The next change is written too, at the latest at the end of the run.
        ws.update(cx, |ws, cx| {
            ws.note_last(&id, Outcome::Unreachable, cx);
            ws.flush_last();
        });
        let l = *read(&path).get(&id).expect("kept");
        assert_eq!(l.how, Outcome::Unreachable);
        assert!(l.connected.is_some());
    }
}
