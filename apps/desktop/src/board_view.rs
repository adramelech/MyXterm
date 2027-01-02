//! The board of many hosts (MON-002): the load, memory, fullest disk and network of chosen sessions' hosts on one page,
//! one row each. Whose turn it is, what is remembered and what gets the mark is `myxterm_monitor::board`; the figures
//! come from one `monitor` per host, as in the panel under the session tree, only less often.
//!
//! A host is asked over the connection of its open tab, else over one of the board's own, which signs in by the rules
//! of Run on hosts: only with what needs no question, only to a host key that is trusted. What needs a person says so
//! in its row. Nothing begins before "Watch" on the page with the list, and then with a draw of the page: a board nobody
//! sees starts nothing, its questions end with the next answer, and its own connections are closed after ten minutes.
//!
//! PROD (UI_SPEC §5): never signed in to by itself. An open tab's connection is used; else one is opened by a press for
//! that host, and after a fault, or when nobody looked for long, by the next press.
//!
//! A saved login that was refused once isn't sent to another host by itself, whatever the board does
//! ([`myxterm_runon::ledger`]); each sign-in of its own is a line in the folder of Run on hosts.

use super::*;
use crate::list_picker::moved;
use crate::monitor::{Hangs, Look, Monitor, Phase, Shot, Stopped};
use crate::run_on::{self, AuthEnv, RunSecrets};
use crate::text_input::{InputEvent, TextInput};
use crate::vault_io::{self, Waited};
use gpui::{ScrollStrategy, Task, UniformListScrollHandle, WeakEntity, canvas, fill};
use myxterm_files::{BoxFuture, Channels, CommandOutput, OpenError, SftpIo};
use myxterm_l10n::{tr, trn};
use myxterm_monitor::Brief;
use myxterm_monitor::board::{
    self, Alarm, At, Column, Fault, LEVELS, MAX_HOSTS, MINUTES, Moment, Over, Roll, Thresholds,
    Trail,
};
use myxterm_monitor::proc;
use myxterm_runon::ledger::{Key, Ledger, Stopped as StoppedKey, uses};
use myxterm_runon::runner::{Gate, NotIn};
use myxterm_runon::{AuthPlan, Exclusion, ExecSettings, Failure, HostState, RunPlan, Target};
use myxterm_sessions::query::Query;
use myxterm_sshterm::EngineLink;
use sidebar_monitor::{Lent, card_figures, percent, rate, why_stopped};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Seconds between two questions to one host, to choose from. The page looks at many; the panel, at one, asks every two.
const PACES: [u16; 3] = [10, 30, 60];
/// Answers of many hosts are drawn together.
const TOGETHER: Duration = Duration::from_millis(300);
/// The chosen sessions are looked at again by a draw that comes this long after the last look, and after any news.
const LOOK: Duration = Duration::from_millis(250);
/// The board's own connections stay this long when nobody looks: a short look at a tab isn't a new sign-in at each host.
/// The hosts are asked nothing meanwhile.
const UNSEEN: Duration = Duration::from_secs(600);
const ROW_H: f32 = 34.0;
/// One pixel a minute.
const LINE_W: f32 = MINUTES as f32;
const UNKNOWN: &str = "\u{2013}";

// ------------------------------------------------------------------------------------------------ one's own connection

/// A connection that only the board has: it ends with this.
struct Own {
    conn: Arc<myxterm_ssh::Connection>,
    link: EngineLink,
}

impl Channels for Own {
    fn is_ready(&self) -> bool {
        !self.conn.is_closed() && self.link.is_ready()
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        self.link.ready()
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        self.link.open_sftp()
    }
    fn exec(
        &self,
        argv: Vec<String>,
        stdin: Vec<u8>,
        most: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        self.link.exec(argv, stdin, most)
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        self.link.open_exec(command)
    }
    fn server_software(&self) -> Option<String> {
        self.link.server_software()
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        self.link.closed()
    }
}

/// What was refused, for all windows and until the app ends: a board that is closed and opened sends nothing again.
fn ledger() -> Arc<Ledger> {
    static ALL: OnceLock<Arc<Ledger>> = OnceLock::new();
    ALL.get_or_init(Arc::default).clone()
}

/// A login that isn't used any more until somebody says so.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Again {
    keys: Vec<Key>,
    /// The saved login's name; `None`: the SSH agent.
    login: Option<String>,
}

impl Again {
    /// `s`: what of all that `t` uses is stopped.
    fn of(t: &Target, s: &StoppedKey) -> Again {
        Again {
            keys: used(t),
            login: match (&s.key, &t.auth) {
                // On the way to a host with a password the agent signs in to the jump hosts.
                (Key::Agent, _) => None,
                (_, AuthPlan::StoredPassword { label, .. }) => Some(label.clone()),
                (_, AuthPlan::Agent | AuthPlan::KeyFiles { .. }) => None,
            },
        }
    }

    fn button(&self) -> String {
        match &self.login {
            Some(l) => tr!("Use the login \u{201C}{login}\u{201D} again", login = l),
            None => tr!("Use the SSH agent again").into(),
        }
    }
}

/// What the whole way to a host uses.
fn used(t: &Target) -> Vec<Key> {
    let mut all = uses(&t.auth, &t.endpoint);
    all.extend(t.jumps.iter().flat_map(|j| uses(&j.auth, &j.endpoint)));
    all
}

/// Why a host isn't connected: in a few words, and whatever else was said about it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Why {
    fault: Fault,
    text: String,
    more: String,
    /// A press on this host's button lets this be used again.
    again: Option<Again>,
    /// It can't be watched at all: remembered, so that it isn't signed in to another time.
    unfit: bool,
}

impl Why {
    fn new(fault: Fault, text: impl Into<String>) -> Why {
        Why {
            fault,
            text: text.into(),
            more: String::new(),
            again: None,
            unfit: false,
        }
    }

    fn more(self, said: &str) -> Why {
        Why {
            more: proc::clean(said),
            ..self
        }
    }

    /// It would use what was refused elsewhere: nothing was sent.
    fn held(t: &Target, s: &StoppedKey) -> Why {
        let (again, at) = (Again::of(t, s), &s.at);
        let text = match &again.login {
            Some(l) => tr!(
                "Not signed in to: the login \u{201C}{login}\u{201D} wasn't taken by {host}.",
                login = l,
                host = at
            ),
            None => tr!(
                "Not signed in to: at {host} the SSH agent waited for somebody.",
                host = at
            ),
        };
        Why {
            again: Some(again),
            ..Why::new(Fault::Held, text)
        }
    }

    /// What became of a sign-in to `t`.
    fn of(n: NotIn, t: &Target) -> Why {
        if let Some(s) = n.held {
            return Why::held(t, &s);
        }
        if n.other_server {
            let text = tr!(
                "Not supported: only Linux hosts with OpenSSH or Dropbear can be watched. Nothing was sent."
            );
            return Why {
                unfit: true,
                ..Why::new(Fault::Final, text)
            };
        }
        let mut why = Why::failed(n.state);
        if n.signing_in {
            // However it ended: the next try would be another sign-in.
            if why.fault == Fault::Network {
                why.text = tr!("The sign-in had no answer. It isn't tried again by itself.").into();
            }
            why.fault = Fault::SignIn;
            why.again = ledger().stopped(&used(t)).map(|s| Again::of(t, &s));
        }
        why
    }

    fn failed(state: HostState) -> Why {
        let failure = match state {
            HostState::NotStarted { failure } => failure,
            HostState::TimedOut { .. } => {
                return Why::new(Fault::Network, tr!("No answer in time."));
            }
            _ => return Why::new(Fault::Network, tr!("The connection has ended.")),
        };
        match failure {
            Failure::Network(m) => Why::new(Fault::Network, tr!("It can't be reached.")).more(&m),
            Failure::HostKey(m) => Why::new(
                Fault::Person,
                tr!("Its host key isn't trusted. Open a tab to it to check the key."),
            )
            .more(&m),
            Failure::Auth(m) => Why::new(
                Fault::SignIn,
                tr!("It couldn't be signed in to. Open a tab to it to sign in there."),
            )
            .more(&m),
            Failure::ExecRefused(m) | Failure::Other(m) => {
                Why::new(Fault::Final, tr!("It can't be connected to.")).more(&m)
            }
        }
    }

    fn left_out(x: Exclusion) -> Why {
        match x {
            Exclusion::NeedsSignIn(why) => Why::new(
                Fault::Person,
                tr!("Open a tab to it to sign in there: {why}.", why = why),
            ),
            Exclusion::SystemEngine => Why::new(
                Fault::Final,
                tr!("Needs MyXterm's own SSH engine (Edit session > Advanced SSH)."),
            ),
            Exclusion::Invalid(why) => Why::new(
                Fault::Person,
                tr!("Only over an open tab: {why}.", why = why),
            ),
            other => Why::new(Fault::Final, other.reason()),
        }
    }

    fn stopped(s: &Stopped) -> Why {
        let fault = match s {
            Stopped::Silent | Stopped::Disconnected => Fault::Network,
            Stopped::NotAShell(_) | Stopped::NotLinux(_) | Stopped::Refused(_) => Fault::Final,
        };
        let said = match s {
            Stopped::NotAShell(said) => said.as_str(),
            _ => "",
        };
        Why::new(fault, why_stopped(s)).more(said)
    }
}

/// The pace in the settings; one that can't be chosen is the usual one.
fn pace(secs: u16) -> Duration {
    let known = PACES.contains(&secs);
    Duration::from_secs(if known { secs } else { PACES[0] }.into())
}

/// Ends a sign-in that is under way when nobody waits for it any more.
struct Under(futures::future::AbortHandle);

impl Drop for Under {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A connection, and whose it is: "ops@web-1 via bastion".
type Opened = Result<(Arc<dyn Channels>, String), Why>;

/// "ops@web-1 via ops@bastion", from what is signed in to.
fn whose(t: &Target) -> String {
    let at = |e: &myxterm_runon::Endpoint| {
        let host = match e.host.contains(':') {
            true => format!("[{}]", e.host),
            false => e.host.clone(),
        };
        match e.port {
            22 => format!("{}@{host}", e.user),
            p => format!("{}@{host}:{p}", e.user),
        }
    };
    let way: Vec<String> = t.jumps.iter().map(|j| at(&j.endpoint)).collect();
    match way.is_empty() {
        true => at(&t.endpoint),
        false => tr!(
            "{target} via {jump}",
            target = at(&t.endpoint),
            jump = way.join(",")
        ),
    }
}

/// How it is signed in to, for the page with the list.
fn method(a: &AuthPlan) -> String {
    match a {
        AuthPlan::Agent => tr!("uses your SSH agent").into(),
        AuthPlan::KeyFiles { files } => {
            let name = files.first().and_then(|f| f.file_name());
            let name = name.map(|n| n.to_string_lossy().into_owned());
            tr!("key file {name}", name = name.unwrap_or_default())
        }
        AuthPlan::StoredPassword { label, .. } => {
            tr!("saved login \u{201C}{login}\u{201D}", login = label)
        }
    }
}

/// The line about one sign-in, written when this ends, also when nobody waited for its result.
struct Record {
    root: Result<PathBuf, String>,
    of: Target,
    result: &'static str,
}

impl Drop for Record {
    fn drop(&mut self) {
        // The folder was tried before the first sign-in, and what it said is on the page with the list.
        let Ok(root) = self.root.clone() else { return };
        let (of, result) = (self.of.clone(), self.result);
        // Nobody waits for it; it runs all the same.
        drop(vault_io::spawn(move || {
            myxterm_runon::audit::signed_in(&root, "board", &of, result).ok()
        }));
    }
}

/// What a sign-in without a question needs, or why there can't be one. Reads the credential store: never on the UI
/// thread.
fn planned(e: &Entry) -> Result<(Target, Vec<PathBuf>), Why> {
    let unread = vault_io::uncached_for(e, &[]);
    if !unread.is_empty() {
        vault_io::read_details_blocking(&unread).map_err(|m| Why::new(Fault::Person, m))?;
    }
    let ids = [e.id.clone()];
    let (found, known) = run_on::resolve_all(&ids, std::slice::from_ref(e), &AuthEnv::detect());
    let mut plan = RunPlan::build("", "", found);
    match (plan.targets.pop(), plan.excluded.pop()) {
        (Some(t), _) => Ok((t, known.unwrap_or_default())),
        (None, Some(x)) => Err(Why::left_out(x.reason)),
        (None, None) => Err(Why::new(Fault::Final, tr!("It can't be connected to."))),
    }
}

async fn sign_in(e: Entry, log: Result<PathBuf, String>, late: Task<()>) -> Opened {
    let entry = e.clone();
    let waited = vault_io::first_or_late(vault_io::spawn(move || planned(&entry)), late).await;
    let (target, known) = match waited {
        Waited::Done(Some(r)) => r?,
        Waited::Done(None) => return Err(Why::new(Fault::Person, vault_io::lost())),
        Waited::Late(_) => {
            return Err(Why::new(
                Fault::Person,
                tr!(
                    "The {store} didn't answer.",
                    store = crate::credentials_view::store_name()
                ),
            ));
        }
    };
    let rt = myxterm_sshterm::runtime().map_err(|e| {
        Why::new(Fault::Final, tr!("It can't be connected to.")).more(&e.to_string())
    })?;
    // Before a connection is made for nothing.
    if let Some(s) = ledger().stopped(&used(&target)) {
        return Err(Why::held(&target, &s));
    }
    let secrets = Arc::new(RunSecrets::of(
        std::slice::from_ref(&e.id),
        std::slice::from_ref(&e),
    ));
    let settings = ExecSettings::new(known);
    let gate = Gate {
        ledger: ledger(),
        server: |name| crate::monitor::may_ask(Some(name)),
    };
    let record = Record {
        root: log,
        of: target.clone(),
        result: "given up before its end",
    };
    let to = target.clone();
    let (work, abort) = futures::future::abortable(async move {
        // All of it: this writes the line when it ends or is given up.
        let mut record = record;
        let r = myxterm_runon::runner::sign_in(&to, &settings, secrets, Some(gate)).await;
        record.result = match &r {
            Ok(_) => "signed in",
            Err(n) if n.signing_in => "not signed in",
            Err(_) => "no sign-in was sent",
        };
        r
    });
    let _under = Under(abort);
    let conn = match rt.spawn(work).await {
        Ok(Ok(r)) => r.map_err(|n| Why::of(n, &target))?,
        _ => return Err(Why::new(Fault::Network, tr!("The connection has ended."))),
    };
    let conn = Arc::new(conn);
    let link = EngineLink::for_connection(&conn, rt.handle().clone());
    Ok((Arc::new(Own { conn, link }), whose(&target)))
}

// ------------------------------------------------------------------------------------------------ the rows

struct Up {
    link: Arc<dyn Channels>,
    /// Whose connection it is, for the pages that are opened over it.
    host: String,
    /// The board's own one, not an open tab's.
    own: bool,
    monitor: Entity<Monitor>,
    look: Look,
    _sub: Subscription,
}

struct Row {
    entry: Entry,
    /// What signs it in, with what its folder gives (SESS-002): after another login or a new yes it begins anew.
    signs: myxterm_sessions::Resolved,
    prod: bool,
    /// Why this host is left alone.
    quiet: Option<&'static str>,
    up: Option<Up>,
    /// The sign-in under way.
    task: Option<Task<()>>,
    why: Option<Why>,
    phase: Phase,
    trail: Trail,
    alarm: Alarm,
    /// The last figures, and whether they are of the connection it has now.
    brief: Option<Brief>,
    fresh: bool,
    shot: Option<Arc<Shot>>,
    /// What hangs on this host. Kept from one connection of the board to the next, so that they don't pile up there.
    hangs: Arc<Hangs>,
}

impl Row {
    fn new(entry: Entry, signs: myxterm_sessions::Resolved) -> Row {
        Row {
            entry,
            signs,
            prod: false,
            quiet: None,
            up: None,
            task: None,
            why: None,
            phase: Phase::Off,
            trail: Trail::default(),
            alarm: Alarm::default(),
            brief: None,
            fresh: false,
            shot: None,
            hangs: Arc::default(),
        }
    }

    /// Nothing is connected and nothing is on its way.
    fn down(&mut self) {
        (self.up, self.task, self.fresh) = (None, None, false);
        self.phase = Phase::Off;
    }

    /// The board signed in to it, or does so now.
    fn own(&self) -> bool {
        self.task.is_some() || self.up.as_ref().is_some_and(|u| u.own)
    }

    /// Whether `e` leads to the same account of the same host in the same way.
    fn leads_to(&self, e: &Entry, signs: &myxterm_sessions::Resolved) -> bool {
        let old = &self.entry;
        crate::place::of(old) == crate::place::of(e)
            && self.signs == *signs
            && old.identity_file == e.identity_file
            && old.ssh == e.ssh
    }
}

/// How a row stands, for its dot and its words.
struct State {
    dot: (u32, bool),
    /// Instead of the figures.
    text: Option<String>,
    more: String,
}

/// The sessions to choose from, read once when the choice opens.
struct Choice {
    all: Vec<Choosable>,
    /// Indexes into `all` that fit the filter.
    found: Vec<usize>,
    picked: Vec<String>,
    /// How each ticked one would be signed in to, once that is known.
    plans: HashMap<String, Result<String, String>>,
    /// Reads the plans that aren't known yet.
    planning: Option<Task<()>>,
    /// Those of an open tab, which needs no sign-in.
    lent: HashSet<String>,
    /// Why no line can be written about a sign-in.
    unlogged: Option<String>,
    at: usize,
    filter: Entity<TextInput>,
    scroll: UniformListScrollHandle,
    _sub: Subscription,
}

struct Choosable {
    id: String,
    name: String,
    place: String,
    env: Option<String>,
    search: String,
}

/// Tests: what stands behind a session instead of a real host.
#[cfg(test)]
#[derive(Clone)]
pub(super) enum Fake {
    Host(Arc<crate::monitor::tests::Host>),
    Fails(Fault),
    /// It is signed in to with this saved login; whether that is right.
    Login(&'static str, Option<Arc<crate::monitor::tests::Host>>),
    /// Its sign-in ends after this long.
    Late(Arc<crate::monitor::tests::Host>, Duration),
    /// It never answers.
    Hangs,
}

pub(super) struct Board {
    hub: WeakEntity<Workspace>,
    born: std::time::Instant,
    roll: Roll,
    /// The chosen sessions that there are, in the order they were chosen.
    rows: Vec<Row>,
    /// Indexes into `rows` as they are drawn.
    order: Vec<usize>,
    by: Column,
    limits: Thresholds,
    every: Duration,
    /// PROD hosts that somebody pressed "Connect" for: until they fail, or nobody looks.
    pressed: HashSet<String>,
    /// The highlighted host, by session: it follows the host when the order changes.
    at: Option<String>,
    /// The pointer is over the rows: they stay where they are.
    held: bool,
    choice: Option<Choice>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// When it was last drawn in a window that can be seen, and when the sessions were last looked at.
    seen_at: Duration,
    looked_at: Option<Duration>,
    stale: bool,
    /// Tasks: the next draw, the next try, and the look whether somebody is still there.
    drawing: Option<Task<()>>,
    due: Option<(Duration, Task<()>)>,
    leaving: Option<Task<()>>,
    #[cfg(test)]
    pub fakes: std::collections::HashMap<String, Fake>,
    #[cfg(test)]
    pub tries: Vec<String>,
    /// Its rows are made up.
    #[cfg(test)]
    pictured: bool,
}

impl Focusable for Board {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.choice {
            Some(ch) => ch.filter.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl Workspace {
    /// The board of hosts, one tab. It begins with the page with the list, where the chosen hosts and those of `add`, or
    /// else the sidebar's selection, are ticked: nothing is signed in to before "Watch". Without anything new a board
    /// that runs only comes to the front.
    pub(super) fn open_board(
        &mut self,
        add: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        let mut hosts = self.board_hosts.clone();
        for id in add {
            let ssh = self.entry_by_id(&id).is_some_and(|e| e.kind == Kind::Ssh);
            if ssh && !hosts.contains(&id) {
                hosts.push(id);
            }
        }
        let more = hosts.len() > self.board_hosts.len();
        if hosts.is_empty() {
            hosts = self.run_on_selection();
        }
        let there = self.tabs.iter().enumerate().find_map(|(i, t)| match t {
            Tab::Board(v) => Some((i, v.clone())),
            _ => None,
        });
        let new = there.is_none();
        let (i, view) = there.unwrap_or_else(|| {
            let hub = cx.weak_entity();
            let limits = self.board_limits;
            let view = cx.new(|cx| Board::new(hub, limits, cx));
            (self.push_tab(MAIN_STRIP, Tab::Board(view.clone())), view)
        });
        if new || more || self.board_hosts.is_empty() {
            self.choose_for(&view, hosts, cx);
        }
        self.activate(i, window, cx);
    }

    /// The page with the list, `picked` ticked and first in it.
    fn choose_for(&mut self, view: &Entity<Board>, picked: Vec<String>, cx: &mut Context<Self>) {
        let mut all = self.board_choosable();
        let first: HashSet<&str> = picked.iter().map(String::as_str).collect();
        all.sort_by_key(|x| !first.contains(x.id.as_str()));
        let ticked: Vec<Entry> = (picked.iter().take(MAX_HOSTS))
            .filter_map(|id| self.entry_by_id(id).cloned())
            .collect();
        let lent = (ticked.iter())
            .filter(|e| self.monitor_link(e, cx).is_some())
            .map(|e| e.id.clone())
            .collect();
        let log = self.log_settings.root();
        view.update(cx, |v, cx| v.choose(all, picked, lent, log, cx));
    }

    fn choose_board_hosts(&mut self, mut hosts: Vec<String>, cx: &mut Context<Self>) {
        if hosts.len() > MAX_HOSTS {
            hosts.truncate(MAX_HOSTS);
            self.push_toast(tr!("The board shows at most {n} hosts.", n = MAX_HOSTS), cx);
        }
        self.board_hosts = hosts;
        self.save_settings();
    }

    fn board_choosable(&self) -> Vec<Choosable> {
        let all = self.store.iter().flat_map(|s| s.entries());
        (all.chain(self.imported.iter())
            .filter(|e| e.kind == Kind::Ssh))
        .map(|e| Choosable {
            id: e.id.clone(),
            name: e.name.clone(),
            place: e.label(),
            env: e.environment.clone(),
            search: e.search_text(),
        })
        .collect()
    }

    /// The window can't be seen: no draw will say so.
    pub(super) fn hide_board(&mut self, cx: &mut Context<Self>) {
        for t in &self.tabs {
            if let Tab::Board(v) = t {
                v.update(cx, |v, _| v.unseen());
            }
        }
    }
}

impl Board {
    fn new(hub: WeakEntity<Workspace>, limits: Thresholds, cx: &mut Context<Self>) -> Board {
        Board {
            hub,
            born: cx.background_executor().now(),
            roll: Roll::default(),
            rows: Vec::new(),
            order: Vec::new(),
            by: Column::Name,
            limits,
            every: pace(0),
            pressed: HashSet::new(),
            at: None,
            held: false,
            choice: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            seen_at: Duration::ZERO,
            looked_at: None,
            stale: true,
            drawing: None,
            due: None,
            leaving: None,
            #[cfg(test)]
            fakes: Default::default(),
            #[cfg(test)]
            tries: Vec::new(),
            #[cfg(test)]
            pictured: false,
        }
    }

    fn now(&self, cx: &App) -> Duration {
        let now = cx.background_executor().now();
        now.saturating_duration_since(self.born)
    }

    fn row(&mut self, id: &str) -> Option<&mut Row> {
        self.rows.iter_mut().find(|r| r.entry.id == id)
    }

    fn unseen(&mut self) {
        for up in self.rows.iter().filter_map(|r| r.up.as_ref()) {
            up.look.unseen();
        }
    }

    /// Something changed: drawn with whatever else changes in the next moment. Nothing is drawn when it isn't in front.
    fn news(&mut self, cx: &mut Context<Self>) {
        self.stale = true;
        if self.drawing.is_some() {
            return;
        }
        self.drawing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOGETHER).await;
            let _ = this.update(cx, |v, cx| {
                v.drawing = None;
                cx.notify();
            });
        }));
    }

    /// Called after each draw that somebody can see; the only place where anything begins.
    fn drawn(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.pictured {
            return;
        }
        let at = self.now(cx);
        self.seen_at = at;
        for up in self.rows.iter().filter_map(|r| r.up.as_ref()) {
            up.look.seen();
        }
        // While somebody scrolls there are many draws.
        let lately = self.looked_at.is_some_and(|l| at - l < LOOK);
        if (lately && !self.stale) || self.choice.is_some() {
            return;
        }
        (self.looked_at, self.stale) = (Some(at), false);
        let before = self.rows.len();
        self.look_at_sessions(cx);
        self.connect_next(at, cx);
        self.arrange();
        self.arm(at, cx);
        if self.rows.len() != before {
            cx.notify();
        }
    }

    /// What the chosen sessions are now.
    fn look_at_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let ws = hub.read(cx);
        self.limits = ws.board_limits;
        self.every = pace(ws.board_every);
        let mut old = std::mem::take(&mut self.rows);
        // One look at the file for all of them.
        let chosen = ws.board_hosts.iter().filter_map(|id| ws.entry_by_id(id));
        for (e, signs) in crate::place::signs_all(chosen) {
            let id = &e.id;
            let known = old.iter().position(|r| r.entry.id == *id);
            let mut row = match known.map(|i| old.swap_remove(i)) {
                Some(row) if row.leads_to(e, &signs) => row,
                // Another place: nothing of the old one may stand beside the new name.
                Some(_) => {
                    self.roll.again(id);
                    Row::new(e.clone(), signs)
                }
                None => Row::new(e.clone(), signs),
            };
            row.entry = e.clone();
            row.prod = ws.session_is_prod(Some(id));
            row.quiet = ws.board_quiet(e);
            // It is production since: only a tab's connection, or a press for it.
            let left = row.prod && row.own() && !self.pressed.contains(id);
            if row.quiet.is_some() || left {
                row.down();
            }
            if left {
                self.roll.again(id);
            }
            self.rows.push(row);
        }
        let asked: Vec<String> = (self.rows.iter())
            .filter(|r| r.quiet.is_none())
            .map(|r| r.entry.id.clone())
            .collect();
        self.roll.set(&asked);
    }

    fn connect_next(&mut self, at: Duration, cx: &mut Context<Self>) {
        // An open tab that is signed in needs no turn and no sign-in.
        for i in 0..self.rows.len() {
            let r = &self.rows[i];
            let id = r.entry.id.clone();
            let free = match self.roll.at(&id) {
                Some(At::Waiting | At::Later(_)) => true,
                Some(At::Stopped) => {
                    let why = r.why.as_ref().map(|w| w.fault);
                    // Production is never tried again by itself: a tab may be there since.
                    r.prod || matches!(why, Some(Fault::SignIn | Fault::Person | Fault::Held))
                }
                Some(At::Connecting | At::Up) | None => false,
            };
            if !free {
                continue;
            }
            let entry = r.entry.clone();
            let lent = (self.hub)
                .update(cx, |ws, cx| ws.monitor_link(&entry, cx))
                .ok()
                .flatten();
            if let Some(Lent { link, hangs, host }) = lent {
                self.watch(&id, (link, host), false, hangs, cx);
            }
        }
        let (rows, pressed) = (&self.rows, &self.pressed);
        let may = |id: &str| {
            let row = rows.iter().find(|r| r.entry.id == id);
            row.is_some_and(|r| !r.prod || pressed.contains(id))
        };
        for id in self.roll.next(at, may) {
            self.connect(&id, cx);
        }
    }

    fn connect(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.row(id).map(|r| r.entry.clone()) else {
            return;
        };
        let late = cx.background_executor().timer(vault_io::STORE_TIMEOUT);
        let log = (self.hub)
            .read_with(cx, |ws, _| ws.log_settings.root())
            .unwrap_or_else(|e| Err(e.to_string()));
        #[cfg(test)]
        let opening = {
            self.tries.push(entry.name.clone());
            let fake = self.fakes.get(&entry.name).cloned();
            let exec = cx.background_executor().clone();
            async move {
                match fake {
                    Some(Fake::Host(h)) => Ok(tests::linked(h)),
                    Some(Fake::Login(login, right)) => tests::log_in(login, right).await,
                    Some(Fake::Fails(fault)) => Err(Why::new(fault, "made up")),
                    Some(Fake::Late(h, after)) => {
                        exec.timer(after).await;
                        Ok(tests::linked(h))
                    }
                    Some(Fake::Hangs) => std::future::pending().await,
                    None => sign_in(entry, log, late).await,
                }
            }
        };
        #[cfg(not(test))]
        let opening = sign_in(entry, log, late);
        let of = id.to_owned();
        let task = cx.spawn(async move |this, cx| {
            let opened = opening.await;
            let _ = this.update(cx, |v, cx| {
                match opened {
                    Ok(link) => {
                        let hangs = v.row(&of).map(|r| r.hangs.clone());
                        v.watch(&of, link, true, hangs.unwrap_or_default(), cx);
                        v.release();
                    }
                    Err(why) => v.failed(&of, why, cx),
                }
                v.news(cx);
            });
        });
        if let Some(r) = self.row(id) {
            r.task = Some(task);
        }
    }

    fn failed(&mut self, id: &str, why: Why, cx: &mut Context<Self>) {
        let at = self.now(cx);
        let prod = self.row(id).is_some_and(|r| r.prod);
        // Production: one try for one press.
        self.pressed.remove(id);
        self.roll.failed(id, why.fault, prod, at);
        let (hub, unfit) = (self.hub.clone(), why.unfit);
        let Some(r) = self.row(id) else { return };
        r.down();
        r.why = Some(why);
        if unfit {
            let e = r.entry.clone();
            cx.defer(move |cx| {
                let _ = hub.update(cx, |ws, _| ws.board_not_linux(&e, true));
            });
        }
    }

    /// A sign-in was taken: the hosts that only waited for its login have their turn.
    fn release(&mut self) {
        let ledger = ledger();
        for r in &mut self.rows {
            let again = r.why.as_ref().filter(|w| w.fault == Fault::Held);
            let again = again.and_then(|w| w.again.as_ref());
            if again.is_some_and(|a| ledger.stopped(&a.keys).is_none()) {
                r.why = None;
                self.roll.again(&r.entry.id);
            }
        }
    }

    fn watch(
        &mut self,
        id: &str,
        (link, host): (Arc<dyn Channels>, String),
        own: bool,
        hangs: Arc<Hangs>,
        cx: &mut Context<Self>,
    ) {
        // Signed in while somebody still looks, or for nobody.
        let (seen, every) = (self.now(cx) - self.seen_at < UNSEEN, self.every);
        let of = id.to_owned();
        let Some(r) = self.row(id).filter(|_| seen) else {
            self.roll.again(id);
            return;
        };
        let monitor = cx.new(|_| Monitor::new(link.clone(), hangs));
        let sub = cx.observe(&monitor, move |v: &mut Board, m, cx| v.heard(&of, &m, cx));
        let look = monitor.read(cx).look.clone();
        look.every(every);
        monitor.update(cx, |m, cx| m.start(cx));
        r.up = Some(Up {
            link,
            host,
            own,
            monitor,
            look,
            _sub: sub,
        });
        (r.task, r.why) = (None, None);
        self.roll.up(id);
    }

    /// The monitor of a host has an answer, or its state changed.
    fn heard(&mut self, id: &str, m: &Entity<Monitor>, cx: &mut Context<Self>) {
        let (at, limits) = (self.now(cx), self.limits);
        let (phase, shot, brief) = {
            let m = m.read(cx);
            (m.phase.clone(), m.shot.clone(), m.answer())
        };
        let Some(r) = self.row(id) else { return };
        if r.up.as_ref().is_none_or(|u| u.monitor != *m) {
            return;
        }
        r.phase = phase.clone();
        let mut answered = false;
        if let (Some(s), Some(b)) = (shot, brief)
            && !r.shot.as_ref().is_some_and(|old| Arc::ptr_eq(old, &s))
        {
            r.trail.add(at, &b);
            r.alarm.feed(at, &b, &limits);
            (r.shot, r.brief, r.fresh) = (Some(s), Some(b), true);
            answered = true;
        }
        if answered {
            self.roll.answered(id);
        }
        if let Phase::Stopped(s) = &phase {
            self.failed(id, Why::stopped(s), cx);
            let entry = self.row(id).map(|r| r.entry.clone());
            if let Some(e) = entry.filter(|_| s.for_good()) {
                let hub = self.hub.clone();
                cx.defer(move |cx| {
                    let _ = hub.update(cx, |ws, _| ws.board_not_linux(&e, true));
                });
            }
        }
        self.news(cx);
    }

    /// The rows in their order; not while the pointer is over them, where a press would hit another host.
    fn arrange(&mut self) {
        let count = self.order.len() == self.rows.len();
        if self.held && count && self.by != Column::Name {
            return;
        }
        let rows: Vec<_> = (self.rows.iter())
            .map(|r| (r.entry.name.clone(), r.brief.as_ref().filter(|_| r.fresh)))
            .collect();
        self.order = board::order(&rows, self.by);
    }

    /// The next try, and the look whether somebody is still there. No timer without a reason.
    fn arm(&mut self, at: Duration, cx: &mut Context<Self>) {
        let due = self.roll.due();
        if self.due.as_ref().map(|(t, _)| *t) != due {
            self.due = due.map(|t| {
                let task = cx.spawn(async move |this, cx| {
                    let wait = t.saturating_sub(at) + Duration::from_millis(20);
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |v, cx| {
                        // Only a draw begins anything: without one it stays at this.
                        v.due = None;
                        v.stale = true;
                        cx.notify();
                    });
                });
                (t, task)
            });
        }
        let open = |r: &Row| r.up.is_some() || r.task.is_some();
        if self.leaving.is_some() || !self.rows.iter().any(open) {
            return;
        }
        self.leaving = Some(cx.spawn(async move |this, cx| {
            let unseen = |v: &Board, cx: &App| v.now(cx) - v.seen_at >= UNSEEN;
            loop {
                let Ok(left) =
                    this.update(cx, |v, cx| UNSEEN - (v.now(cx) - v.seen_at).min(UNSEEN))
                else {
                    return;
                };
                if !left.is_zero() {
                    cx.background_executor().timer(left).await;
                    continue;
                }
                // Hosts that say nothing cause no draw: this one shows whether the page is in front.
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(gone) = this.update(cx, |v, cx| {
                    let gone = unseen(v, cx);
                    if gone {
                        v.park();
                    }
                    gone
                }) else {
                    return;
                };
                if gone {
                    return;
                }
            }
        }));
    }

    /// Nobody looks: all connections of its own are closed. The figures stay, marked as old.
    fn park(&mut self) {
        self.roll.park();
        self.pressed.clear();
        for r in &mut self.rows {
            r.down();
        }
        (self.leaving, self.due, self.stale) = (None, None, true);
    }

    /// The button of one host. The press is for this host, and for the login that was refused before it.
    fn retry(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(r) = self.row(id) else { return };
        // What hung on the host may still be there: no second one.
        let (e, prod, why) = (r.entry.clone(), r.prod, r.why.take());
        if let Some(a) = why.and_then(|w| w.again) {
            ledger().allow(&a.keys);
        }
        if prod {
            self.pressed.insert(id.to_owned());
        }
        if !matches!(self.roll.at(id), Some(At::Connecting | At::Up)) {
            self.roll.again(id);
        }
        // "Not a Linux host" was remembered: asked for by name, it is asked again.
        let hub = self.hub.clone();
        cx.defer(move |cx| {
            let _ = hub.update(cx, |ws, _| ws.board_not_linux(&e, false));
        });
        self.stale = true;
        cx.notify();
    }

    /// Hosts that "Try all again" is for: none of production, and none whose login was refused.
    fn retried_together(&self) -> Vec<String> {
        let down = |r: &&Row| {
            let at = self.roll.at(&r.entry.id);
            matches!(at, Some(At::Later(_) | At::Stopped))
                && !r.prod
                && r.quiet.is_none()
                && r.why.as_ref().is_none_or(|w| w.again.is_none())
        };
        let down = self.rows.iter().filter(down);
        down.map(|r| r.entry.id.clone()).collect()
    }

    fn retry_all(&mut self, cx: &mut Context<Self>) {
        for id in self.retried_together() {
            self.retry(&id, cx);
        }
    }

    /// Opens the session of a row, or comes to its tab.
    fn open_tab(&self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (hub, id) = (self.hub.clone(), id.to_owned());
        window.defer(cx, move |window, cx| {
            let _ = hub.update(cx, |ws, cx| {
                if let Some(e) = ws.entry_by_id(&id).cloned() {
                    ws.open_entry(&e, false, window, cx);
                }
            });
        });
    }

    /// All processes of a host that is watched, over the connection it is watched on.
    fn open_processes(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.row(id) else {
            return;
        };
        let Some(up) = &r.up else {
            return;
        };
        let whose = processes_view::Whose {
            host: up.host.clone(),
            env: r.entry.environment.clone(),
            session: Some(r.entry.id.clone()),
            view: None,
            link: up.link.clone(),
        };
        let hub = self.hub.clone();
        window.defer(cx, move |window, cx| {
            let _ = hub.update(cx, |ws, cx| ws.open_processes_of(whose, window, cx));
        });
    }

    fn sort(&mut self, by: Column, cx: &mut Context<Self>) {
        (self.by, self.held) = (by, false);
        self.arrange();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// The next pace; kept in the settings.
    fn next_pace(&mut self, cx: &mut Context<Self>) {
        let at = (PACES.iter()).position(|p| pace(*p) == self.every);
        let next = PACES[at.map_or(0, |i| (i + 1) % PACES.len())];
        self.every = pace(next);
        for up in self.rows.iter().filter_map(|r| r.up.as_ref()) {
            up.look.every(self.every);
        }
        let hub = self.hub.clone();
        cx.defer(move |cx| {
            let _ = hub.update(cx, |ws, _| {
                ws.board_every = next;
                ws.save_settings();
            });
        });
        cx.notify();
    }

    /// The next limit for a figure; kept in the settings.
    fn next_limit(&mut self, of: Over, cx: &mut Context<Self>) {
        let limit = match of {
            Over::Cpu => &mut self.limits.cpu,
            Over::Memory => &mut self.limits.memory,
            Over::Disk => &mut self.limits.disk,
        };
        let at = LEVELS.iter().position(|l| l == limit).unwrap_or(0);
        *limit = LEVELS[(at + 1) % LEVELS.len()];
        let limits = self.limits;
        let at = self.now(cx);
        for r in &mut self.rows {
            r.alarm = Alarm::default();
            if let Some(b) = r.brief.as_ref().filter(|_| r.fresh) {
                r.alarm.feed(at, b, &limits);
            }
        }
        let hub = self.hub.clone();
        cx.defer(move |cx| {
            let _ = hub.update(cx, |ws, _| {
                ws.board_limits = limits;
                ws.save_settings();
            });
        });
        cx.notify();
    }

    // ---------------------------------------------------------------- the choice

    fn choose(
        &mut self,
        all: Vec<Choosable>,
        picked: Vec<String>,
        lent: HashSet<String>,
        log: Result<PathBuf, String>,
        cx: &mut Context<Self>,
    ) {
        let filter = cx.new(|cx| {
            TextInput::new(tr!("Filter SSH sessions to add"), "", cx)
                .first_line_paste()
                .max_len(128)
        });
        let sub = cx.subscribe(&filter, |v: &mut Board, _, _: &InputEvent, cx| {
            v.filter_choice(cx);
            cx.notify();
        });
        let there = |id: &String| all.iter().any(|x| x.id == *id);
        let picked = picked.into_iter().filter(there).collect();
        self.choice = Some(Choice {
            found: (0..all.len()).collect(),
            all,
            picked,
            plans: HashMap::new(),
            planning: None,
            lent,
            unlogged: None,
            at: 0,
            filter,
            scroll: UniformListScrollHandle::new(),
            _sub: sub,
        });
        // It reads the workspace, which is what calls this.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |v, cx| v.plan(Some(log), cx));
        });
        cx.notify();
    }

    /// Finds out how the ticked hosts would be signed in to: what is saved, no secret and nothing of the hosts. With
    /// `log` also whether a line can be written about it.
    fn plan(&mut self, log: Option<Result<PathBuf, String>>, cx: &mut Context<Self>) {
        let Some(ch) = &mut self.choice else { return };
        let new = |id: &&String| !ch.plans.contains_key(*id);
        let ids: Vec<String> = (ch.picked.iter().take(MAX_HOSTS).filter(new))
            .cloned()
            .collect();
        // One at a time: the end of this one looks again.
        if ch.planning.is_some() || ids.is_empty() && log.is_none() {
            return;
        }
        let entries: Vec<Entry> = match self.hub.upgrade() {
            Some(hub) => {
                let ws = hub.read(cx);
                ids.iter()
                    .filter_map(|id| ws.entry_by_id(id).cloned())
                    .collect()
            }
            None => return,
        };
        let work = vault_io::spawn(move || {
            let how = |e: &Entry| match planned(e) {
                Ok((t, _)) => Ok(format!("{} \u{b7} {}", whose(&t), method(&t.auth))), // l10n: not-ui put together from translated parts
                Err(w) => Err(w.text),
            };
            let plans: Vec<_> = entries.iter().map(|e| (e.id.clone(), how(e))).collect();
            let log = log.map(|root| {
                let there = |r: PathBuf| match myxterm_runon::audit::ensure_dir(&r) {
                    Ok(_) => Ok(()),
                    Err(e) => Err(format!("{}: {e}", r.display())), // l10n: not-ui a path and the system's words
                };
                root.and_then(there).err()
            });
            (plans, log)
        });
        ch.planning = Some(cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |v, cx| {
                let Some(ch) = &mut v.choice else { return };
                ch.planning = None;
                // Those it said nothing about aren't asked for again.
                for id in ids {
                    ch.plans.entry(id).or_insert(Err(String::new()));
                }
                if let Ok((plans, log)) = done {
                    ch.plans.extend(plans);
                    ch.unlogged = log.unwrap_or(ch.unlogged.take());
                }
                v.plan(None, cx);
                cx.notify();
            });
        }));
    }

    fn filter_choice(&mut self, cx: &App) {
        let Some(ch) = &mut self.choice else { return };
        let query = Query::parse(&ch.filter.read(cx).text());
        let fits = |i: &usize| query.fits(&ch.all[*i].search);
        ch.found = (0..ch.all.len()).filter(fits).collect();
        ch.at = 0;
        ch.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn open_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let this = cx.entity();
        window.defer(cx, move |window, cx| {
            hub.update(cx, |ws, cx| {
                let picked = ws.board_hosts.clone();
                ws.choose_for(&this, picked, cx);
            });
            let to = this.focus_handle(cx);
            window.focus(&to, cx);
        });
    }

    fn tick(&mut self, pos: usize, cx: &mut Context<Self>) {
        let Some(ch) = &mut self.choice else { return };
        let Some(x) = ch.found.get(pos).map(|i| &ch.all[*i]) else {
            return;
        };
        match ch.picked.iter().position(|p| *p == x.id) {
            Some(i) => {
                ch.picked.remove(i);
            }
            None => ch.picked.push(x.id.clone()),
        }
        ch.at = pos;
        self.plan(None, cx);
        cx.notify();
    }

    /// Closes the choice; with `watch` the ticked sessions are the board's from now on.
    fn end_choice(&mut self, watch: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ch) = self.choice.take() else {
            return;
        };
        self.stale = true;
        window.focus(&self.focus, cx);
        if watch {
            let (hub, this) = (self.hub.clone(), cx.weak_entity());
            cx.defer(move |cx| {
                let _ = hub.update(cx, |ws, cx| ws.choose_board_hosts(ch.picked, cx));
                let _ = this.update(cx, |_, cx| cx.notify());
            });
        }
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        if m.control || m.alt || m.platform {
            return;
        }
        if key == "tab" {
            if m.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            return;
        }
        if let Some(ch) = &mut self.choice {
            // Only from the search field: a button has its own Enter.
            let in_field = ch.filter.focus_handle(cx).is_focused(window);
            let empty = ch.filter.read(cx).text().is_empty();
            match key {
                "escape" => self.end_choice(false, window, cx),
                "enter" if in_field && ev.is_held => {}
                "enter" if in_field => {
                    let at = ch.at;
                    self.tick(at, cx)
                }
                _ if in_field => match moved(key, Some(ch.at), ch.found.len(), empty) {
                    Some(at) => {
                        ch.at = at;
                        ch.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
                        cx.notify();
                    }
                    None => return,
                },
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(window) {
            return;
        }
        let pos = self.position();
        match key {
            // A held key's repeats would go on into the terminal that opens.
            "enter" if ev.is_held => {}
            "enter" => {
                if let Some(id) = pos.and(self.at.clone()) {
                    self.open_tab(&id, window, cx);
                }
            }
            _ => {
                let next = match pos {
                    None if matches!(key, "up" | "down") && !self.order.is_empty() => Some(0),
                    _ => moved(key, pos, self.order.len(), true),
                };
                let Some(at) = next else { return };
                self.at = (self.order.get(at)).map(|i| self.rows[*i].entry.id.clone());
                self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    /// Where the highlighted host stands now.
    fn position(&self) -> Option<usize> {
        let at = self.at.as_deref()?;
        (self.order.iter()).position(|i| self.rows.get(*i).is_some_and(|r| r.entry.id == at))
    }

    // ---------------------------------------------------------------- drawing

    fn state(&self, r: &Row) -> State {
        let say = |dot, text: String| State {
            dot,
            text: Some(text),
            more: String::new(),
        };
        let quiet = (color::TEXT_TERTIARY, false);
        if let Some(why) = r.quiet {
            return say(quiet, why.to_owned());
        }
        let failed = |dot, again: bool| {
            let why = r.why.as_ref();
            let text = why.map_or_else(String::new, |w| w.text.clone());
            State {
                dot,
                text: Some(if again {
                    tr!("{why} It is tried again by itself.", why = text)
                } else {
                    text
                }),
                more: why.map_or_else(String::new, |w| w.more.clone()),
            }
        };
        match self.roll.at(&r.entry.id) {
            Some(At::Up) => match &r.phase {
                Phase::Running if r.fresh => State {
                    dot: (color::OK, true),
                    text: None,
                    more: String::new(),
                },
                Phase::Away if r.fresh => State {
                    dot: quiet,
                    text: None,
                    more: String::new(),
                },
                Phase::NoAnswer => say(
                    (color::WARN, false),
                    tr!("No answer from the host. Asking once more\u{2026}").to_owned(),
                ),
                _ => say(quiet, tr!("Asking the host\u{2026}").to_owned()),
            },
            Some(At::Connecting) => say(
                quiet,
                tr!(ctx = "board of hosts", "Connecting\u{2026}").to_owned(),
            ),
            Some(At::Later(_)) => failed((color::ERROR, false), true),
            Some(At::Stopped) => match r.why.as_ref().map(|w| w.fault) {
                Some(Fault::Person | Fault::Held) => failed((color::WARN, false), false),
                _ => failed((color::ERROR, false), false),
            },
            Some(At::Waiting) if r.prod && !self.pressed.contains(&r.entry.id) => say(
                quiet,
                tr!(
                    safety,
                    "PROD: not signed in to by itself. Open a tab, or press Connect below."
                )
                .to_owned(),
            ),
            Some(At::Waiting) | None => say(
                quiet,
                tr!(ctx = "board of hosts", "Waiting for its turn").to_owned(),
            ),
        }
    }

    /// How many there are, answer, are over a limit, and don't answer.
    fn counts(&self) -> [usize; 4] {
        let mut n = [self.rows.len(), 0, 0, 0];
        for r in self.rows.iter().filter(|r| r.quiet.is_none()) {
            let at = self.roll.at(&r.entry.id);
            n[1] += usize::from(at == Some(At::Up) && r.fresh);
            n[2] += usize::from(r.fresh && r.alarm.any());
            n[3] += usize::from(matches!(at, Some(At::Later(_) | At::Stopped)));
        }
        n
    }

    fn summary(&self) -> String {
        let [all, up, over, down] = self.counts();
        let mut parts = vec![
            trn!(
                ctx = "board of hosts",
                n = all,
                one = "{n} host",
                other = "{n} hosts"
            ),
            tr!(ctx = "board of hosts", "{n} answering", n = up),
        ];
        if over > 0 {
            parts.push(tr!(ctx = "board of hosts", "{n} over a limit", n = over));
        }
        if down > 0 {
            parts.push(tr!(ctx = "board of hosts", "{n} not connected", n = down));
        }
        parts.join(" \u{b7} ")
    }

    fn head(&self, cx: &mut Context<Self>) -> gpui::Div {
        let limit =
            |id: &'static str, of: Over, what: &'static str, n: u8, cx: &mut Context<Self>| {
                let label = if n == 0 {
                    tr!(ctx = "limit of a figure", "{figure}: off", figure = what)
                } else {
                    format!("{what}: {n} %") // l10n: not-ui put together from translated parts
                };
                small(id, label)
                    .debug_selector(move || id.into())
                    .tooltip(crate::files_panel::tip(
                        tr!("From here on the figure gets a mark. A press takes the next limit."),
                        &[],
                    ))
                    .on_click(cx.listener(move |v, _, _, cx| v.next_limit(of, cx)))
            };
        let down = !self.retried_together().is_empty();
        let held = (self.rows.iter()).any(|r| r.why.as_ref().is_some_and(|w| w.again.is_some()));
        let pace = tr!("Ask every {n} s", n = self.every.as_secs().max(1));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!("Board of hosts")),
                    )
                    .child(
                        div()
                            .id("board-summary")
                            .debug_selector(|| "board-summary".into())
                            .role(gpui::Role::Status)
                            .flex_1()
                            .min_w(px(160.0))
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(self.summary()),
                    )
                    .when(down, |d| {
                        d.child(
                            Workspace::button_kind(
                                "board-retry-all",
                                "refresh",
                                tr!(button, "Try all again"),
                                ButtonKind::Ghost,
                            )
                            .on_click(cx.listener(|v, _, _, cx| v.retry_all(cx))),
                        )
                    })
                    .child(
                        Workspace::button_kind(
                            "board-choose",
                            "list",
                            tr!(button, "Choose hosts\u{2026}"),
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "board-choose".into())
                        .on_click(cx.listener(|v, _, window, cx| v.open_choice(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("Mark from:"))
                    .child(limit(
                        "board-limit-cpu",
                        Over::Cpu,
                        tr!(ctx = "host monitor", "CPU"),
                        self.limits.cpu,
                        cx,
                    ))
                    .child(limit(
                        "board-limit-memory",
                        Over::Memory,
                        tr!(ctx = "host monitor", "Memory"),
                        self.limits.memory,
                        cx,
                    ))
                    .child(limit(
                        "board-limit-disk",
                        Over::Disk,
                        tr!(ctx = "host monitor", "Disk"),
                        self.limits.disk,
                        cx,
                    ))
                    .child(
                        small("board-pace", pace)
                            .debug_selector(|| "board-pace".into())
                            .tooltip(crate::files_panel::tip(
                                tr!(
                                    "How often each host is asked. A press takes the next pace: a slower one leaves less in the hosts' own logs."
                                ),
                                &[],
                            ))
                            .on_click(cx.listener(|v, _, _, cx| v.next_pace(cx))),
                    ),
            )
            .when(held, |d| {
                d.child(
                    div()
                        .id("board-held")
                        .debug_selector(|| "board-held".into())
                        .role(gpui::Role::Status)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(tr!(
                            "A sign-in failed. What it used isn't sent to any host again until you press the button of one that needs it, so that no account gets locked."
                        )),
                )
            })
    }

    /// The names of the columns; a press sorts by one.
    fn titles(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let title =
            |id: &'static str, by: Option<Column>, label: &'static str, cx: &mut Context<Self>| {
                let on = by == Some(self.by);
                let d = div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(label);
                match by {
                    Some(by) => focusable_flat(d)
                        .role(gpui::Role::Button)
                        .aria_label(tr!("Sort by {column}", column = label))
                        .cursor_pointer()
                        .rounded(px(size::R_SM))
                        .hover(|s| s.bg(c(color::HOVER)))
                        .on_click(cx.listener(move |v, _, _, cx| v.sort(by, cx))),
                    None => d,
                }
                .into_any_element()
            };
        let cells = Cells {
            name: title(
                "board-by-name",
                Some(Column::Name),
                tr!(ctx = "board of hosts", "Host"),
                cx,
            ),
            rest: vec![
                (
                    FIGURE_W,
                    title(
                        "board-by-cpu",
                        Some(Column::Cpu),
                        tr!(ctx = "host monitor", "CPU"),
                        cx,
                    ),
                ),
                (
                    FIGURE_W,
                    title(
                        "board-by-memory",
                        Some(Column::Memory),
                        tr!(ctx = "host monitor", "Memory"),
                        cx,
                    ),
                ),
                (
                    FIGURE_W,
                    title(
                        "board-by-disk",
                        Some(Column::Disk),
                        tr!(ctx = "host monitor", "Disk"),
                        cx,
                    ),
                ),
                (
                    LOAD_W,
                    title("board-load", None, tr!(ctx = "board of hosts", "Load"), cx),
                ),
                (LINE_W, title("board-line", None, self.line_title(), cx)),
                (
                    NET_W,
                    title(
                        "board-by-net",
                        Some(Column::Net),
                        tr!(ctx = "board of hosts", "Network"),
                        cx,
                    ),
                ),
            ],
        };
        cells
            .draw(div(), 24.0)
            .flex_none()
            .pl(px(8.0 + 16.0))
            .pr(px(crate::page_scroll::ROOM))
            .text_size(px(size::CAPTION))
            .into_any_element()
    }

    /// What the line of the last hours shows: the figure the rows are sorted by.
    fn line_title(&self) -> &'static str {
        match self.by {
            Column::Memory => tr!("Memory, last 3 hours"),
            Column::Net => tr!("Network, last 3 hours"),
            Column::Name | Column::Cpu | Column::Disk => tr!("CPU, last 3 hours"),
        }
    }

    fn figures(&self, r: &Row, b: &Brief, cx: &App) -> Vec<(f32, gpui::AnyElement)> {
        let share = |v: Option<f32>| v.map_or_else(|| UNKNOWN.to_owned(), |v| percent(v.into()));
        let figure = |text: String, over: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .when(over, |d| {
                    d.font_weight(FontWeight::BOLD)
                        .text_color(c(color::WARN))
                        .child(icon("warning", 12.0, color::WARN))
                })
                .child(text)
                .into_any_element()
        };
        let load = b
            .load
            .map_or_else(|| UNKNOWN.to_owned(), |l| format!("{:.2}", l[0]));
        let net = (b.net).map_or_else(
            || UNKNOWN.to_owned(),
            |(down, up)| format!("\u{2193} {}  \u{2191} {}", rate(down), rate(up)), // l10n: not-ui numbers
        );
        let line = r.trail.until(self.now(cx));
        vec![
            (FIGURE_W, figure(share(b.cpu), r.alarm.is(Over::Cpu))),
            (
                FIGURE_W,
                figure(share(board::memory(b)), r.alarm.is(Over::Memory)),
            ),
            (
                FIGURE_W,
                figure(share(board::disk(b)), r.alarm.is(Over::Disk)),
            ),
            (LOAD_W, figure(load, false)),
            (LINE_W, self.line(line)),
            (NET_W, figure(net, false)),
        ]
    }

    /// The last hours as thin columns, newest at the right; a gap where nothing was asked.
    fn line(&self, moments: Vec<Option<Moment>>) -> gpui::AnyElement {
        let most = (moments.iter().flatten().filter_map(|m| m.net)).fold(0.0f64, f64::max);
        let by = self.by;
        let height = move |m: &Moment| match by {
            Column::Memory => m.memory,
            Column::Net => m.net.filter(|_| most > 0.0).map(|n| (n / most) as f32),
            Column::Name | Column::Cpu | Column::Disk => m.cpu,
        };
        canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                for (i, m) in moments.iter().rev().enumerate() {
                    let Some(h) = m.as_ref().and_then(height) else {
                        continue;
                    };
                    // An idle host still shows a line, so that it differs from "not asked".
                    let h = (b.size.height * h.clamp(0.0, 1.0)).max(px(1.0));
                    let at = gpui::point(b.right() - px((i + 1) as f32), b.bottom() - h);
                    let column = gpui::Bounds::new(at, gpui::size(px(1.0), h));
                    window.paint_quad(fill(column, c(color::ACCENT)));
                }
            },
        )
        .h(px(20.0))
        .w_full()
        .bg(c(theme::segment_track()))
        .into_any_element()
    }

    /// Everything a row says, for a screen reader and on hover.
    fn spoken(&self, r: &Row, s: &State) -> String {
        let mut said = vec![r.entry.name.clone(), r.entry.label()];
        said.extend(r.entry.environment.as_deref().map(env_label));
        match (&s.text, &r.brief) {
            (None, Some(b)) => {
                let share =
                    |v: Option<f32>| v.map_or_else(|| UNKNOWN.to_owned(), |v| percent(v.into()));
                said.push(tr!(
                    "CPU {cpu}, memory {memory}, fullest disk {disk}, network {network}",
                    cpu = share(b.cpu),
                    memory = share(board::memory(b)),
                    disk = match &b.disk {
                        Some(d) =>
                            format!("{} ({})", percent(f64::from(d.percent) / 100.0), d.path),
                        None => UNKNOWN.to_owned(),
                    },
                    network = b
                        .net
                        .map_or_else(|| UNKNOWN.to_owned(), |(d, u)| rate(d + u))
                ));
                if r.alarm.any() {
                    said.push(tr!("over a limit").to_owned());
                }
            }
            (Some(t), _) => said.push(t.clone()),
            (None, None) => {}
        }
        if !s.more.is_empty() {
            said.push(s.more.clone());
        }
        said.join("\n")
    }

    fn draw_row(&self, pos: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let r = self.rows.get(*self.order.get(pos)?)?;
        let s = self.state(r);
        let (id, on) = (r.entry.id.clone(), self.at.as_deref() == Some(&r.entry.id));
        let (tints, whole) = (theme::tints(), self.spoken(r, &s));
        let (col, filled) = s.dot;
        let name = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_w_0()
            .children((r.entry.environment.as_deref()).and_then(|e| env_marker(Some(e))))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(r.entry.name.clone()),
            )
            .into_any_element();
        let row = div()
            .id(("board-row", pos))
            .debug_selector(move || format!("board-row-{pos}"))
            .role(gpui::Role::ListItem)
            .aria_label(whole.clone())
            .aria_selected(on)
            .w_full()
            .h(px(ROW_H))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .when(on && tints, |d| d.bg(c(color::SELECTED)))
            // High contrast has no tinted fills: an outline in the focus colour.
            .when(on && !tints, |d| {
                d.border_2().border_color(c(color::ACCENT))
            })
            .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
            .tooltip(crate::files_panel::tip(whole, &[]))
            .on_click(cx.listener(move |v, ev: &gpui::ClickEvent, window, cx| {
                window.focus(&v.focus, cx);
                v.at = Some(id.clone());
                if ev.click_count() == 2 {
                    v.open_tab(&id, window, cx);
                }
                cx.notify();
            }))
            .child(
                div()
                    .size(px(8.0))
                    .flex_none()
                    .rounded_full()
                    .border_1()
                    .border_color(c(col))
                    .when(filled, |d| d.bg(c(col))),
            );
        let cells = match (&s.text, &r.brief) {
            (None, Some(b)) => {
                // Old figures never look like new ones.
                let old = r.phase != Phase::Running;
                let rest = self.figures(r, b, cx);
                Cells { name, rest }
                    .draw(div(), ROW_H)
                    .when(old, |d| d.opacity(0.5))
            }
            _ => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(div().flex_none().max_w(gpui::relative(0.5)).child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(s.text.unwrap_or_default()),
                ),
        };
        Some(row.child(cells).into_any_element())
    }

    /// The highlighted host: what its row has no room for, and what can be done.
    fn detail(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let r = &self.rows[*self.order.get(self.position()?)?];
        let s = self.state(r);
        let id = r.entry.id.clone();
        let (open, again, processes) = (id.clone(), id.clone(), id.clone());
        let not_linux = r.quiet.is_some() && !r.entry.ssh.no_monitor && !r.prod;
        let at = self.roll.at(&id);
        let ask =
            r.prod && r.quiet.is_none() && at == Some(At::Waiting) && !self.pressed.contains(&id);
        let stopped = ask || matches!(at, Some(At::Later(_) | At::Stopped));
        let again_words = match r.why.as_ref().and_then(|w| w.again.as_ref()) {
            Some(a) => a.button(),
            None if r.prod => tr!(button, ctx = "board of hosts", "Connect").into(),
            None => tr!(ctx = "host monitor", "Try again").into(),
        };
        let host = r.up.as_ref().map(|u| u.host.clone());
        let mut text = vec![host.unwrap_or_else(|| r.entry.label())];
        match (&s.text, &r.brief) {
            (Some(t), _) => text.push(t.clone()),
            (None, Some(b)) => {
                let up = b.disk.as_ref();
                text.extend(up.map(|d| {
                    tr!(
                        "Fullest disk: {path}, {percent} used",
                        path = d.path,
                        percent = percent(f64::from(d.percent) / 100.0)
                    )
                }));
                let cards = r.shot.iter().flat_map(|s| &s.cards);
                text.extend(cards.map(|c| {
                    let name = tr!("Graphics card {n}", n = c.index);
                    format!("{name}: {}", card_figures(c)) // l10n: not-ui put together from translated parts
                }));
            }
            (None, None) => {}
        }
        if !s.more.is_empty() {
            text.push(s.more);
        }
        Some(
            div()
                .debug_selector(|| "board-detail".into())
                .flex_none()
                .p_2()
                .rounded(px(size::R_LG))
                .bg(c(color::SURFACE))
                .border_1()
                .border_color(c(color::BORDER))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                // The buttons first: notices come up in the corner at the right, over whatever is there.
                .when(stopped || not_linux, |d| {
                    d.child(
                        Workspace::button_kind(
                            "board-retry",
                            "",
                            again_words,
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "board-retry".into())
                        .on_click(cx.listener(move |v, _, _, cx| v.retry(&again, cx))),
                    )
                })
                .when(r.up.is_some() && r.phase == Phase::Running, |d| {
                    d.child(
                        Workspace::button_kind(
                            "board-processes",
                            "",
                            tr!(ctx = "host monitor", "All processes\u{2026}"),
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "board-processes".into())
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.open_processes(&processes, window, cx)
                        })),
                    )
                })
                .child(
                    Workspace::button_kind(
                        "board-open",
                        "",
                        tr!(button, "Open tab"),
                        ButtonKind::Secondary,
                    )
                    .debug_selector(|| "board-open".into())
                    .on_click(cx.listener(move |v, _, window, cx| v.open_tab(&open, window, cx))),
                )
                .children(r.entry.environment.as_deref().map(|e| env_plate(e, true)))
                .child(
                    div()
                        .flex_none()
                        .max_w_full()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(r.entry.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(200.0))
                        .max_h(px(60.0))
                        .overflow_hidden()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(text.join(" \u{b7} ")),
                )
                .into_any_element(),
        )
    }

    fn hosts(&self, cx: &mut Context<Self>) -> gpui::Div {
        let focus = self.focus.clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.titles(cx))
            .child(
                div()
                    .id("board-rows")
                    .debug_selector(|| "board-rows".into())
                    .track_focus(&focus)
                    .tab_index(0)
                    .role(gpui::Role::List)
                    .aria_label(tr!("Board of hosts"))
                    .focus_visible(|s| s.shadow(theme::focus_ring_inside()))
                    .rounded(px(size::R_MD))
                    .flex_1()
                    .min_h(px(ROW_H))
                    .on_hover(cx.listener(|v, over: &bool, _, _| v.held = *over))
                    .child(crate::page_scroll::tracked_rows(
                        "board-rows-bar",
                        div().size_full(),
                        &self.scroll,
                        gpui::uniform_list(
                            "board-list",
                            self.order.len(),
                            cx.processor(|v, range: Range<usize>, _, cx| {
                                range.filter_map(|i| v.draw_row(i, cx)).collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.scroll)
                        .size_full()
                        .pr(px(crate::page_scroll::ROOM)),
                    )),
            )
            .children(self.detail(cx))
    }

    fn choice(&self, ch: &Choice, cx: &mut Context<Self>) -> gpui::Div {
        let n = ch.picked.len();
        let shown: Rc<Vec<String>> = Rc::new(
            (ch.found.iter())
                .take(MAX_HOSTS)
                .map(|i| ch.all[*i].id.clone())
                .collect(),
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            // The buttons at the top: a small window never pushes them out, and the notices in the corner below don't
            // cover them.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!("Hosts on the board")),
                    )
                    .child(div().flex_1())
                    .child(
                        Workspace::button_kind(
                            "board-watch",
                            "",
                            trn!(
                                n = n.min(MAX_HOSTS),
                                one = "Watch {n} host",
                                other = "Watch {n} hosts"
                            ),
                            ButtonKind::Primary,
                        )
                        .debug_selector(|| "board-watch".into())
                        .on_click(cx.listener(|v, _, window, cx| v.end_choice(true, window, cx))),
                    )
                    .child(
                        Workspace::button_kind(
                            "board-cancel",
                            "",
                            tr!(button, ctx = "session tree", "Cancel"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|v, _, window, cx| v.end_choice(false, window, cx))),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!(
                        "Nothing is signed in to before you press Watch. Then, while the board is in front, MyXterm connects to these hosts as their rows say and asks each every {n} seconds for its load, with one read-only shell command. Nothing is installed. A host that would ask you something waits until you open its tab, and one of PROD until you press Connect.",
                        n = self.every.as_secs()
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!(
                        "The hosts log each sign-in, and with auditing also every question. A board that is open all day can look like a scan there: tell those who watch these logs. MyXterm writes its own line about each sign-in to the folder of Run on hosts."
                    )),
            )
            .children(ch.unlogged.as_ref().map(|e| {
                div()
                    .debug_selector(|| "board-unlogged".into())
                    .flex_none()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child(tr!("No line can be written about the sign-ins ({why}).", why = e))
            }))
            .when(n > MAX_HOSTS, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(c(color::WARN))
                        .child(tr!("The board shows at most {n} hosts.", n = MAX_HOSTS)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(200.0)).child(ch.filter.clone()))
                    .child(
                        Workspace::button_kind(
                            "board-all",
                            "",
                            tr!(button, "Tick all in the list"),
                            ButtonKind::Ghost,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(ch) = &mut v.choice {
                                for id in shown.iter() {
                                    if !ch.picked.contains(id) {
                                        ch.picked.push(id.clone());
                                    }
                                }
                            }
                            v.plan(None, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        Workspace::button_kind(
                            "board-none",
                            "",
                            tr!(button, "Untick all"),
                            ButtonKind::Ghost,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(ch) = &mut v.choice {
                                ch.picked.clear();
                            }
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .id("board-choice")
                    .debug_selector(|| "board-choice".into())
                    .flex_1()
                    .min_h(px(28.0))
                    .child(crate::page_scroll::tracked_rows(
                        "board-choice-bar",
                        div().size_full(),
                        &ch.scroll,
                        gpui::uniform_list(
                            "board-choice-list",
                            ch.found.len(),
                            cx.processor(|v, range: Range<usize>, _, cx| {
                                range
                                    .filter_map(|i| v.choice_row(i, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&ch.scroll)
                        .size_full()
                        .pr(px(crate::page_scroll::ROOM)),
                    ))
                    .when(ch.all.is_empty(), |d| {
                        d.child(tr!("There are no saved SSH sessions yet."))
                    }),
            )
    }

    fn choice_row(&self, pos: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let ch = self.choice.as_ref()?;
        let x = &ch.all[*ch.found.get(pos)?];
        let (on, here, tints) = (ch.picked.contains(&x.id), ch.at == pos, theme::tints());
        // The account, the way and what is used, as far as it is known.
        let how = match ch.plans.get(&x.id).filter(|_| on) {
            _ if on && ch.lent.contains(&x.id) => {
                tr!("{host} \u{b7} over its open tab", host = x.place)
            }
            Some(Ok(how)) => how.clone(),
            Some(Err(why)) if !why.is_empty() => format!("{} \u{b7} {why}", x.place), // l10n: not-ui put together from translated parts
            _ => x.place.clone(),
        };
        Some(
            div()
                .id(("board-pick", pos))
                .debug_selector(move || format!("board-pick-{pos}"))
                .role(gpui::Role::CheckBox)
                .aria_label(format!("{}, {how}", x.name)) // l10n: not-ui put together from translated parts
                .aria_selected(on)
                .w_full()
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .when(here && tints, |d| d.bg(c(color::SELECTED)))
                .when(here && !tints, |d| {
                    d.border_2().border_color(c(color::ACCENT))
                })
                .when(!here, |d| d.hover(|s| s.bg(c(color::HOVER))))
                .on_click(cx.listener(move |v, _, window, cx| {
                    window.focus(&v.focus_handle(cx), cx);
                    v.tick(pos, cx)
                }))
                .child(
                    div()
                        .size(px(16.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(c(if on {
                            color::ACCENT
                        } else {
                            color::CONTROL_BORDER
                        }))
                        .when(on, |d| {
                            d.bg(c(color::ACCENT))
                                .child(icon("check", 12.0, color::ON_FILL))
                        }),
                )
                .child(div().flex_1().min_w_0().truncate().child(x.name.clone()))
                .children(env_marker(x.env.as_deref()))
                .child(
                    div()
                        .max_w(gpui::relative(0.65))
                        .truncate()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(how),
                )
                .into_any_element(),
        )
    }
}

const FIGURE_W: f32 = 64.0;
const LOAD_W: f32 = 56.0;
const NET_W: f32 = 170.0;

/// A row's name and figures. What a narrow page has no room for goes to a second line that isn't seen, the last ones
/// first, so that the titles and all rows leave out the same.
struct Cells {
    name: gpui::AnyElement,
    rest: Vec<(f32, gpui::AnyElement)>,
}

impl Cells {
    fn draw(self, d: gpui::Div, h: f32) -> gpui::Div {
        let cell = move |d: gpui::Div| d.h(px(h)).flex().items_center().overflow_hidden();
        d.flex_1()
            .min_w_0()
            .h(px(h))
            .flex()
            .flex_wrap()
            .content_start()
            .overflow_hidden()
            .gap_x(px(12.0))
            .child(cell(div().flex_1().min_w(px(140.0))).child(self.name))
            .children(
                (self.rest.into_iter())
                    .map(|(w, e)| cell(div().flex_none().w(px(w)).whitespace_nowrap()).child(e)),
            )
    }
}

/// A small button of words alone.
fn small(id: &'static str, label: String) -> gpui::Stateful<gpui::Div> {
    focusable_flat(div().id(id))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .h(px(24.0))
        .px_2()
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_MD))
        .cursor_pointer()
        .text_color(c(color::TEXT_SECONDARY))
        .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
        .child(label)
}

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.is_visible() {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = this.update(cx, |v, cx| v.drawn(cx));
            });
        }
        let body = match &self.choice {
            Some(ch) => self.choice(ch, cx),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.head(cx))
                .child(self.hosts(cx)),
        };
        div()
            .id("board")
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .child(body)
    }
}

#[cfg(test)]
#[path = "board_view_tests.rs"]
pub(super) mod tests;
