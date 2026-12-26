//! "Check which hosts answer" (SESS-112): one TCP connection to each chosen session's host and port, when the user asks
//! and never by itself. The tree shows a mark per session until the check is old or the session points elsewhere.
//!
//! Nothing is sent and nobody signs in. Sessions that somebody else connects for this computer (a jump host, a tunnel, a
//! proxy) can't be checked from here; they are counted, not guessed.

use super::*;
use futures::StreamExt as _;
use myxterm_nettools::{self as nt, Event, Outcome, Run, port::HostState};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// An answer says something for this long. No timer: an old mark goes with the next redraw.
const FRESH: Duration = Duration::from_secs(10 * 60);
/// Hosts named in the message; the rest are counted.
const NAMED: usize = 5;

struct Mark {
    /// `None`: still being checked.
    state: Option<HostState>,
    at: Instant,
    /// "10:42".
    clock: String,
    endpoint: (String, u16),
}

#[derive(Default)]
pub(crate) struct Reach {
    marks: HashMap<String, Mark>,
    /// What is being checked, with the sessions of each host.
    asked: Vec<((String, u16), Vec<String>)>,
    /// Sessions that can't be checked from here.
    skipped: usize,
    /// Sessions of a team that nobody here has confirmed: not contacted.
    unconfirmed: Vec<String>,
    run: Option<Run>,
    task: Option<gpui::Task<()>>,
    /// The saved sessions the marks belong to.
    revision: u64,
}

/// The mark of a row: (icon, colour, words for the tooltip).
type RowMark = (&'static str, u32, String);

fn state_text(s: &HostState, port: u16) -> String {
    match s {
        HostState::Answers(ms) => tr!(
            "answers on port {port} ({ms} ms)",
            port = port,
            ms = ms.round()
        ),
        HostState::Refused => tr!("nothing listens on port {port}", port = port),
        HostState::Silent => tr!("no answer on port {port}", port = port),
        HostState::NoName => tr!("the host name wasn't found").into(),
        HostState::Error(e) => e.clone(),
    }
}

impl Reach {
    pub(super) fn row(&self, id: &str) -> Option<RowMark> {
        let m = (self.marks.get(id)).filter(|m| m.at.elapsed() < FRESH)?;
        let (icon, colour, what) = match &m.state {
            None => ("clock", color::TEXT_TERTIARY, tr!("being checked…").into()),
            Some(s @ HostState::Answers(_)) => {
                ("status-ok", color::OK, state_text(s, m.endpoint.1))
            }
            Some(s) => ("status-error", color::WARN, state_text(s, m.endpoint.1)),
        };
        let text = match m.state {
            None => what,
            Some(_) => tr!("{what}, checked {time}", what = what, time = m.clock),
        };
        Some((icon, colour, text))
    }

    fn answers(&self, ids: &[String]) -> bool {
        (ids.first().and_then(|id| self.marks.get(id)))
            .is_some_and(|m| matches!(m.state, Some(HostState::Answers(_))))
    }

    /// Every session was checked and every host answers.
    fn all_well(&self) -> bool {
        self.skipped == 0
            && self.unconfirmed.is_empty()
            && self.asked.iter().all(|(_, ids)| self.answers(ids))
    }

    /// "12 of 14 hosts answer. No answer: sw3, sw7. Not checked, …: 2."
    fn summary(&self, name: impl Fn(&str) -> String) -> String {
        let answers = |ids: &[String]| self.answers(ids);
        if let ([(at, ids)], 0, []) = (
            self.asked.as_slice(),
            self.skipped,
            self.unconfirmed.as_slice(),
        ) && let Some(id) = ids.first()
            && let Some(state) = self.marks.get(id).and_then(|m| m.state.as_ref())
        {
            return tr!(
                "{name}: {what}.",
                name = name(id),
                what = state_text(state, at.1)
            );
        }
        let (n, of) = (
            self.asked.iter().filter(|(_, ids)| answers(ids)).count(),
            self.asked.len(),
        );
        let mut out = vec![trn!(
            n = of,
            one = "{yes} of {n} host answers.",
            other = "{yes} of {n} hosts answer.",
            yes = n
        )];
        let silent: Vec<String> = (self.asked.iter())
            .filter(|(_, ids)| !answers(ids))
            .filter_map(|(_, ids)| ids.first().map(|id| name(id)))
            .collect();
        let some = |all: &[String]| {
            let names = all[..all.len().min(NAMED)].join(", ");
            if all.len() <= NAMED {
                return names;
            }
            trn!(
                n = all.len() - NAMED,
                one = "{names} and {n} more",
                other = "{names} and {n} more",
                names = names
            )
        };
        if !silent.is_empty() {
            out.push(tr!("No answer: {names}.", names = some(&silent)));
        }
        if !self.unconfirmed.is_empty() {
            let all: Vec<String> = self.unconfirmed.iter().map(|id| name(id)).collect();
            out.push(tr!(
                "Not checked, because you haven't confirmed yet where your team says they are: {names}.",
                names = some(&all)
            ));
        }
        if self.skipped > 0 {
            out.push(tr!(
                "Not checked, because something else connects for them (a jump host, a tunnel, a proxy) or they have no host: {n}.",
                n = self.skipped
            ));
        }
        out.join(" ")
    }
}

impl Workspace {
    /// The sessions the tree's selection stands for, folders included, each once.
    fn selected_ids(&self) -> Vec<String> {
        let (mut ids, folders) = self.selection_payload();
        if let Some(store) = self.store.as_ref() {
            for f in &folders {
                ids.extend(store.in_folder(f));
            }
        }
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        ids
    }

    /// The palette's command: the selection in the tree.
    pub(super) fn check_selected_hosts(&mut self, cx: &mut Context<Self>) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            self.info = Some(tr!("Select a session or a folder in the tree first.").into());
            cx.notify();
            return;
        }
        self.check_hosts(&ids, cx);
    }

    /// The menu of session `id`: the selection it is in, or the session alone.
    pub(super) fn check_hosts_with(&mut self, id: &str, cx: &mut Context<Self>) {
        match self.selection_size_with(id) {
            Some(_) => self.check_selected_hosts(cx),
            None => self.check_hosts(&[id.to_owned()], cx),
        }
    }

    pub(super) fn check_hosts(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let mut asked: Vec<((String, u16), Vec<String>)> = Vec::new();
        let mut place: HashMap<(String, u16), usize> = HashMap::new();
        let mut skipped = 0;
        let (mut unconfirmed, mut why) = (Vec::new(), None);
        let by_id: HashMap<&str, &Entry> = (self.saved_entries().iter())
            .map(|e| (e.id.as_str(), e))
            .collect();
        for id in ids {
            let e = by_id
                .get(id.as_str())
                .copied()
                .or_else(|| self.entry_by_id(id));
            // A check is a connection too: none to a place that a team has chosen and nobody here has confirmed (TEAM-001).
            if let Some(Err(e)) = e.map(crate::connect::team_settled) {
                unconfirmed.push(id.clone());
                why.get_or_insert(e);
                continue;
            }
            let Some(at) = e.and_then(Entry::direct_endpoint) else {
                skipped += 1;
                continue;
            };
            let i = *place.entry(at.clone()).or_insert_with(|| {
                asked.push((at, Vec::new()));
                asked.len() - 1
            });
            asked[i].1.push(id.clone());
        }
        let hosts: Vec<(String, u16)> = asked.iter().map(|(at, _)| at.clone()).collect();
        if let (true, Some(why)) = (hosts.is_empty(), why) {
            self.info = Some(why);
            cx.notify();
            return;
        }
        if hosts.is_empty() {
            self.info = Some(tr!(
                "Nothing to check from here: something else connects for these sessions (a jump host, a tunnel, a proxy), or they have no host."
            ).into());
            cx.notify();
            return;
        }
        if hosts.len() > nt::port::MAX_HOSTS {
            self.banner = Some(tr!(
                "That is {n} hosts; at most {max} are checked at once. Choose a smaller folder.",
                n = hosts.len(),
                max = nt::port::MAX_HOSTS
            ));
            cx.notify();
            return;
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let started = nt::hosts_check(hosts, nt::port::DEFAULT_TIMEOUT, move |e| {
            let _ = tx.unbounded_send(e);
        });
        let run = match started {
            Ok(run) => run,
            Err(e) => {
                self.banner = Some(tr!("Not checked: {e}.", e = e));
                cx.notify();
                return;
            }
        };
        let r = &mut self.reach;
        // An earlier check stops; hosts it hadn't come to lose their mark.
        r.marks.retain(|_, m| m.state.is_some());
        for (endpoint, ids) in &asked {
            for id in ids {
                let mark = Mark {
                    state: None,
                    at: Instant::now(),
                    clock: String::new(),
                    endpoint: endpoint.clone(),
                };
                r.marks.insert(id.clone(), mark);
            }
        }
        (r.asked, r.skipped, r.run) = (asked, skipped, Some(run));
        r.unconfirmed = unconfirmed;
        r.revision = self.store.as_ref().map_or(0, |s| s.revision());
        r.task = Some(cx.spawn(async move |this, cx| {
            while let Some(e) = rx.next().await {
                // Whatever came meanwhile is one redraw.
                let mut all = vec![e];
                while let Ok(e) = rx.try_recv() {
                    all.push(e);
                }
                if this.update(cx, |ws, cx| ws.reach_events(all, cx)).is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn reach_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        for e in events {
            match e {
                Event::Host { index, state } => {
                    let r = &mut self.reach;
                    let clock = crate::reconnect::clock_hhmm();
                    for id in r.asked.get(index).map_or(&[][..], |(_, ids)| ids) {
                        if let Some(m) = r.marks.get_mut(id) {
                            (m.state, m.at) = (Some(state.clone()), Instant::now());
                            m.clock.clone_from(&clock);
                        }
                    }
                }
                Event::Finished(o) => {
                    self.reach.run = None;
                    match o {
                        Outcome::Failed(e) => self.banner = Some(tr!("Not checked: {e}.", e = e)),
                        _ => {
                            let text = self.reach.summary(|id| {
                                self.entry_by_id(id)
                                    .map(|e| e.name.clone())
                                    .unwrap_or_default()
                            });
                            if self.reach.all_well() {
                                self.push_toast(text, cx);
                            } else {
                                // Names to read: it stays until closed.
                                self.info = Some(text);
                            }
                        }
                    }
                    self.reach.marks.retain(|_, m| m.state.is_some());
                }
                _ => {}
            }
        }
        cx.notify();
    }

    /// Runs after every change of the workspace: a session that points elsewhere now loses its mark.
    pub(super) fn reach_after_change(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if self.reach.marks.is_empty() || self.reach.revision == store.revision() {
            return;
        }
        self.reach.revision = store.revision();
        let now: HashMap<&str, &Entry> =
            store.entries().iter().map(|e| (e.id.as_str(), e)).collect();
        self.reach.marks.retain(|id, m| {
            now.get(id.as_str())
                .is_none_or(|e| e.direct_endpoint().as_ref() == Some(&m.endpoint))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn mark(state: HostState) -> Mark {
        Mark {
            state: Some(state),
            at: Instant::now(),
            clock: "10:42".into(),
            endpoint: ("192.0.2.1".into(), 22),
        }
    }

    #[test]
    fn the_message_counts_hosts_and_names_the_silent_ones() {
        let mut r = Reach {
            skipped: 2,
            ..Reach::default()
        };
        for i in 0..9 {
            let id = format!("sw{i}");
            r.asked
                .push(((id.clone(), 22), vec![id.clone(), format!("{id}-b")]));
            let s = if i < 2 {
                HostState::Answers(1.0)
            } else {
                HostState::Silent
            };
            r.marks.insert(id, mark(s));
        }
        assert_eq!(
            r.summary(|id| id.to_owned()),
            "2 of 9 hosts answer. No answer: sw2, sw3, sw4, sw5, sw6 and 2 more. Not checked, because something else \
             connects for them (a jump host, a tunnel, a proxy) or they have no host: 2."
        );
    }

    #[test]
    fn a_mark_is_a_sign_and_words_and_grows_old() {
        let mut r = Reach::default();
        r.marks.insert("a".into(), mark(HostState::Answers(12.4)));
        r.marks.insert("b".into(), mark(HostState::Refused));
        let (icon, _, text) = r.row("a").expect("mark");
        assert_eq!(
            (icon, text.as_str()),
            ("status-ok", "answers on port 22 (12 ms), checked 10:42")
        );
        let (icon, _, text) = r.row("b").expect("mark");
        assert_eq!(
            (icon, text.as_str()),
            ("status-error", "nothing listens on port 22, checked 10:42")
        );
        if let Some(long_ago) = Instant::now().checked_sub(FRESH) {
            r.marks.get_mut("a").expect("a").at = long_ago;
            assert!(r.row("a").is_none());
        }
    }

    #[test]
    fn a_teams_session_is_not_contacted_before_its_answer() {
        in_profile("workspace::reach_view::tests::unconfirmed_child");
    }

    /// REG-294, seen by hand on Windows: the check contacted the host of a new session without the question.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_teams_session_is_not_contacted_before_its_answer"]
    fn unconfirmed_child(cx: &mut TestAppContext) {
        use myxterm_sessions::{Ask, TeamMark};
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let listen = || {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
            l.set_nonblocking(true).expect("mode");
            l
        };
        let (theirs, own) = (listen(), listen());
        let add = |name: &str, l: &std::net::TcpListener, cx: &mut VisualTestContext| {
            let port = l.local_addr().expect("addr").port();
            let e = myxterm_sessions::entry(name, "127.0.0.1", None, Some(port));
            ws.update(cx, |ws, _| {
                ws.store.as_mut().expect("store").add(e).expect("add")
            })
        };
        let (team, mine) = (add("team-sw", &theirs, cx), add("my-sw", &own, cx));
        let mark = |ask: Ask, cx: &mut VisualTestContext| {
            ws.update(cx, |ws, _| {
                let store = ws.store.as_mut().expect("store");
                let mut e = store.get(&team).expect("entry").clone();
                e.team = Some(TeamMark {
                    ask,
                    ..TeamMark::default()
                });
                store.update(e).expect("update");
            })
        };
        let finished = |cx: &mut VisualTestContext| {
            for _ in 0..200 {
                cx.run_until_parked();
                if ws.read_with(cx, |ws, _| ws.reach.run.is_none()) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("the check goes on");
        };
        for ask in [Ask::New, Ask::Changed] {
            mark(ask, cx);
            ws.update(cx, |ws, cx| {
                ws.info = None;
                ws.check_hosts(std::slice::from_ref(&team), cx);
                assert!(ws.reach.run.is_none());
                assert!(ws.info.as_deref().expect("said").contains("team-sw"));
            });
            // With another one: that one is checked, and it is said which isn't.
            ws.update(cx, |ws, cx| {
                ws.check_hosts(&[team.clone(), mine.clone()], cx)
            });
            finished(cx);
            ws.read_with(cx, |ws, _| {
                assert!(ws.reach.row(&mine).is_some() && ws.reach.row(&team).is_none());
                assert!(!ws.reach.all_well(), "so the message stays");
                let name = |id: &str| ws.entry_by_id(id).expect("entry").name.clone();
                assert!(
                    ws.reach
                        .summary(name)
                        .contains("confirmed yet where your team says they are: team-sw.")
                );
            });
            assert!(own.accept().is_ok());
            assert!(theirs.accept().is_err(), "{ask:?} was contacted");
        }
        mark(Ask::No, cx);
        ws.update(cx, |ws, cx| ws.check_hosts(std::slice::from_ref(&team), cx));
        finished(cx);
        assert!(theirs.accept().is_ok(), "confirmed, it is checked");
    }

    #[test]
    fn the_tree_shows_who_answers() {
        in_profile("workspace::reach_view::tests::who_answers_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_tree_shows_who_answers"]
    fn who_answers_child(cx: &mut TestAppContext) {
        // The network is real: this computer's own loopback.
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 0);
        let up = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let gone = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let port = |l: &std::net::TcpListener| l.local_addr().expect("addr").port();
        let (yes, no) = (port(&up), port(&gone));
        drop(gone);
        let add = |port: u16, jump: Option<&str>, cx: &mut VisualTestContext| {
            let mut e = myxterm_sessions::entry("sw", "127.0.0.1", None, Some(port));
            e.folder = vec!["DC".into()];
            e.jump = jump.map(Into::into);
            ws.update(cx, |ws, _| {
                ws.store.as_mut().expect("store").add(e).expect("add")
            })
        };
        let (a, twin, b) = (add(yes, None, cx), add(yes, None, cx), add(no, None, cx));
        let far = add(yes, Some("ops@192.0.2.9"), cx);
        ws.update(cx, |ws, cx| {
            let all = ws
                .store
                .as_ref()
                .expect("store")
                .in_folder(&["DC".to_owned()]);
            ws.check_hosts(&all, cx);
            assert_eq!((ws.reach.asked.len(), ws.reach.skipped), (2, 1));
            assert_eq!(ws.reach.row(&a).expect("a").0, "clock");
        });
        for _ in 0..200 {
            cx.run_until_parked();
            if ws.read_with(cx, |ws, _| ws.reach.run.is_none()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.reach.row(&a).expect("a").0, "status-ok");
            assert_eq!(ws.reach.row(&twin).expect("twin").0, "status-ok");
            assert_eq!(ws.reach.row(&b).expect("b").0, "status-error");
            assert!(ws.reach.row(&far).is_none(), "never guessed");
        });
        // Edited to another port: the answer was about the old one.
        ws.update(cx, |ws, cx| {
            let store = ws.store.as_mut().expect("store");
            let mut e = store.get(&a).expect("a").clone();
            e.port = Some(no);
            store.update(e).expect("update");
            cx.notify();
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert!(ws.reach.row(&a).is_none());
            assert!(ws.reach.row(&twin).is_some());
        });
    }
}
