//! A database tab (DB-001, preview): PostgreSQL through the SSH connection of the tab it was opened from, read only. What
//! is said to the server and how its answers are read is `crates/db`'s; this is the page around it.
//!
//! Nothing connects without a press, nothing connects again by itself, and nothing here is saved: neither a password nor a
//! statement. The tab uses the one SSH connection it was opened on: a terminal that reconnected has another one.
//!
//! PROD (UI_SPEC §5): the strip can't be hidden and names what the server itself said it is, read fresh. A held key runs
//! nothing, nor does a key that was on its way when the tab came to the front.

use super::*;
use crate::cert_replace::{CertReplace, CertReplaceEvent, Changed};
use crate::rdp_view::pins_path;
use crate::secure_input::SecureInput;
use crate::text_input::{InputEvent, TextInput};
use gpui::{KeyUpEvent, Subscription, Task};
use myxterm_db::fail::{Fail, Method};
use myxterm_db::first::{self, Refused};
use myxterm_db::pg::{End, Limits, SignIn};
use myxterm_db::place::{Hop, Place};
use myxterm_db::rows::{Column, Row};
use myxterm_db::session::{Event, Opener, Session, Setup, Welcome, session};
use myxterm_db::text::shown;
use myxterm_db::tls::Tls;
use myxterm_db::tree::{Branch, Leaf};
use myxterm_runon::ChordGuard;
use myxterm_sshterm::through::{NotThrough, Through};
use myxterm_tlstrust::pins::{Lookup, PinStore};
use myxterm_tlstrust::{CertFailure, CertInfo, CertPin, Trust};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

#[path = "db_page.rs"]
mod page;
#[path = "db_query.rs"]
mod query;

const PORT: &str = "5432"; // l10n: not-ui PostgreSQL's port
/// A key this soon after the tab came to the front was meant for another one.
const JUST_UP: Duration = Duration::from_millis(300);
/// Statements that can be called back, and what they may take together.
const HISTORY: usize = 100;
const HISTORY_BYTES: usize = 1024 * 1024;
/// Notices of the server that are shown.
const NOTICES: usize = 20;

/// The way to the database: a tab's SSH connection, or a test's.
pub(super) trait Way: Send + Sync {
    fn stations(&self) -> Vec<Hop>;
    fn opener(&self, host: String, port: u16) -> Opener;
    /// Runs the connection where the streams live. A panic there ends this one connection.
    fn start(&self, work: futures::future::BoxFuture<'static, ()>);
}

impl Way for Through {
    fn stations(&self) -> Vec<Hop> {
        (self.way().iter())
            .map(|s| Hop {
                user: s.user.clone(),
                host: s.host.clone(),
                port: s.port,
                key: s.key.clone(),
            })
            .collect()
    }
    fn opener(&self, host: String, port: u16) -> Opener {
        let way = self.clone();
        Arc::new(move || {
            let (way, host) = (way.clone(), host.clone());
            Box::pin(async move {
                let s = way.open(&host, port).await?;
                Ok(Box::new(s) as Box<dyn myxterm_db::wire::Stream>)
            })
        })
    }
    fn start(&self, work: futures::future::BoxFuture<'static, ()>) {
        drop(self.runtime().spawn(work));
    }
}

/// Where the form leads.
#[derive(Clone, PartialEq, Eq)]
struct Goal {
    host: String,
    port: u16,
    database: String,
    user: String,
    tls: bool,
}

impl Goal {
    fn address(&self) -> String {
        match self.host.contains(':') {
            true => format!("[{}]:{}", self.host.trim_matches(['[', ']']), self.port),
            false => format!("{}:{}", self.host, self.port),
        }
    }
}

struct Form {
    host: Entity<TextInput>,
    port: Entity<TextInput>,
    database: Entity<TextInput>,
    user: Entity<TextInput>,
    password: Entity<SecureInput>,
    /// `None`: with TLS unless the database is on the SSH host itself.
    tls: Option<bool>,
    tls_box: FocusHandle,
    /// The user says it is production, whatever the session says.
    prod: bool,
    prod_box: FocusHandle,
}

enum Stage {
    Form,
    Connecting,
    /// The certificate isn't trusted. The password waits for the answer and goes with it.
    Certificate {
        info: Box<CertInfo>,
        password: Option<Zeroizing<String>>,
        /// PROD: the button was pressed once.
        armed: bool,
    },
    Changed(Entity<CertReplace>, #[allow(dead_code)] Subscription),
    Ready,
    /// The connection is gone; what it brought is still here.
    Ended,
}

struct Running {
    run: u64,
    /// "More rows" of the result on screen.
    more: bool,
    /// The wish to stop: asked for, then whether the server got it.
    stop: Option<Option<bool>>,
}

/// A result on screen.
struct Table {
    run: u64,
    columns: Vec<Column>,
    /// Shared with a copy or a file that is being written.
    rows: Arc<Vec<Row>>,
    widths: Vec<f32>,
    end: End,
    /// Its next page is gone: it was closed after its time or the connection ended.
    closed: bool,
    at: (usize, usize),
    /// How far it is scrolled to the right.
    x: f32,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Node {
    Schema(String),
    Relation(String, String),
}

/// A line of the tree as it is drawn.
struct Twig {
    deep: usize,
    icon: &'static str,
    name: String,
    /// What stands behind the name.
    more: String,
    /// It can be opened.
    node: Option<Node>,
    /// A line that only says something: `true` when it is a problem.
    says: Option<bool>,
}

#[derive(Default)]
struct Tree {
    got: HashMap<Branch, Result<(Vec<Leaf>, bool), String>>,
    /// Asked for, not answered.
    asked: HashSet<Branch>,
    open: HashSet<Node>,
    lines: Vec<Twig>,
    at: usize,
    /// The search that the tables were asked with.
    found_word: String,
}

pub(crate) struct DbView {
    ws: gpui::WeakEntity<Workspace>,
    /// The saved session of the terminal it came from, for its environment.
    session: Option<String>,
    /// The terminal's environment when this was opened: never milder than that.
    env: Option<String>,
    /// `ops@web-1`, as that connection is signed in.
    via: String,
    way: Arc<dyn Way>,
    form: Form,
    stage: Stage,
    goal: Option<Goal>,
    /// The number of the server that answered last time, for the same goal.
    before: Option<(Goal, String)>,
    /// The password while it is being signed in, in case the certificate has to be looked at first.
    password: Option<Zeroizing<String>>,
    line: Option<Session>,
    welcome: Option<Box<Welcome>>,
    /// It follows another server, by its last word.
    replica: bool,
    /// The settings that say how values are written were changed by the statement itself.
    other_format: bool,
    runs: u64,
    running: Option<Running>,
    table: Option<Table>,
    /// How the last statement ended, and whether that is a problem.
    said: Option<(bool, String)>,
    notices: Vec<String>,
    tree: Tree,
    find: Entity<TextInput>,
    /// The statement, line by line.
    lines: Vec<Entity<TextInput>>,
    history: std::collections::VecDeque<String>,
    /// Where in the history the field is, and what was typed before.
    back: Option<(usize, String)>,
    stored: bool,
    stored_box: FocusHandle,
    guard: ChordGuard,
    up_at: Option<Instant>,
    /// The page changed under the keyboard: it goes to its place there, if it was on this page.
    refocus: bool,
    focus: FocusHandle,
    tree_focus: FocusHandle,
    grid_focus: FocusHandle,
    tree_scroll: gpui::UniformListScrollHandle,
    grid_scroll: gpui::UniformListScrollHandle,
    query_scroll: gpui::ScrollHandle,
    pub scroll: crate::page_scroll::PageScroll,
    _events: Task<()>,
    _saving: Task<()>,
    _subs: Vec<Subscription>,
}

impl Focusable for DbView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.stage {
            Stage::Form => self.form.host.focus_handle(cx),
            Stage::Changed(card, _) => card.focus_handle(cx),
            Stage::Connecting | Stage::Certificate { .. } => self.focus.clone(),
            Stage::Ready | Stage::Ended => {
                (self.lines.first()).map_or(self.focus.clone(), |l| l.focus_handle(cx))
            }
        }
    }
}

impl DbView {
    fn new(
        ws: gpui::WeakEntity<Workspace>,
        session: Option<String>,
        env: Option<String>,
        way: Arc<dyn Way>,
        cx: &mut Context<Self>,
    ) -> DbView {
        let via =
            (way.stations().last()).map_or(String::new(), |h| format!("{}@{}", h.user, h.host));
        let field = |hint: &str, value: &str, name: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextInput::new(hint, value, cx)
                    .first_line_paste()
                    .max_len(255)
                    .accessible(name, "")
            })
        };
        let form = Form {
            host: field("localhost", "localhost", tr!("Database host"), cx),
            port: field(PORT, PORT, tr!("Database port"), cx),
            database: field("postgres", "", tr!(ctx = "database form", "Database"), cx),
            user: field("postgres", "", tr!("Database account"), cx),
            password: cx.new(|cx| SecureInput::new(tr!(ctx = "sign-in card", "Password"), cx)),
            tls: None,
            tls_box: cx.focus_handle(),
            prod: false,
            prod_box: cx.focus_handle(),
        };
        let find = cx.new(|cx| {
            TextInput::new(tr!("Find a table"), "", cx)
                .first_line_paste()
                .max_len(128)
        });
        // Whether TLS is on by itself depends on the host.
        let subs = vec![cx.subscribe(&form.host, |_, _, _: &InputEvent, cx| cx.notify())];
        let mut v = DbView {
            ws,
            session,
            env,
            via,
            way,
            form,
            stage: Stage::Form,
            goal: None,
            before: None,
            password: None,
            line: None,
            welcome: None,
            replica: false,
            other_format: false,
            runs: 0,
            running: None,
            table: None,
            said: None,
            notices: Vec::new(),
            tree: Tree::default(),
            find,
            lines: Vec::new(),
            history: Default::default(),
            back: None,
            stored: false,
            stored_box: cx.focus_handle(),
            guard: ChordGuard::default(),
            up_at: None,
            refocus: false,
            focus: cx.focus_handle(),
            tree_focus: cx.focus_handle(),
            grid_focus: cx.focus_handle(),
            tree_scroll: gpui::UniformListScrollHandle::new(),
            grid_scroll: gpui::UniformListScrollHandle::new(),
            query_scroll: gpui::ScrollHandle::new(),
            scroll: Default::default(),
            _events: Task::ready(()),
            _saving: Task::ready(()),
            _subs: subs,
        };
        v.set_query("", cx);
        v
    }

    // ---------------------------------------------------------------- what the workspace asks

    /// The SSH host first, which is what tells two of them apart: "localhost" is another machine behind each.
    pub fn title(&self) -> String {
        match (&self.welcome, &self.goal) {
            // l10n: not-ui names
            (Some(w), Some(g)) => format!(
                "{} \u{203a} {} @ {}",
                self.via,
                shown(&w.identity.database),
                g.host
            ),
            _ => tr!(ctx = "tab title", "Database").into(),
        }
    }

    /// With PROD in front, whatever its session is called. `env`: the tab's environment now.
    pub(super) fn title_in(&self, env: Option<&str>) -> String {
        match env.filter(|e| myxterm_sessions::is_prod_env(e)) {
            Some(e) => format!("{} \u{b7} {}", env_label(e), self.title()), // l10n: not-ui names
            None => self.title(),
        }
    }

    /// The stricter one of the session's environment, read fresh, and the user's own word.
    pub fn environment(&self, cx: &App) -> Option<String> {
        let session =
            (self.ws.upgrade()).and_then(|w| w.read(cx).session_env(self.session.as_deref()));
        self.environment_with(session)
    }

    /// The same for the workspace itself, which can't be read while it asks.
    pub(super) fn environment_with(&self, session: Option<String>) -> Option<String> {
        let own = self.form.prod.then(|| "prod".to_owned());
        most_severe_env([session, self.env.clone(), own].into_iter())
    }

    pub(super) fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    fn is_prod(&self, cx: &App) -> bool {
        (self.environment(cx).as_deref()).is_some_and(myxterm_sessions::is_prod_env)
    }

    /// The tab came to the front.
    pub(super) fn came_up(&mut self, cx: &App) {
        self.up_at = Some(cx.background_executor().now());
    }

    fn just_up(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        (self.up_at).is_some_and(|t| now.saturating_duration_since(t) < JUST_UP)
    }

    // ---------------------------------------------------------------- connecting

    fn host_typed(&self, cx: &App) -> String {
        let typed = self.form.host.read(cx).text();
        let typed = typed.trim().trim_start_matches('[').trim_end_matches(']');
        typed.to_owned()
    }

    fn place(&self, host: &str, port: u16) -> Place {
        Place {
            way: self.way.stations(),
            host: host.to_owned(),
            port,
        }
    }

    fn wants_tls(&self, cx: &App) -> bool {
        let host = self.host_typed(cx);
        (self.form.tls).unwrap_or_else(|| !self.place(&host, 1).is_on_the_host())
    }

    fn typed_goal(&self, cx: &App) -> Result<Goal, &'static str> {
        let text = |f: &Entity<TextInput>| f.read(cx).text().trim().to_owned();
        let host = self.host_typed(cx);
        if host.is_empty()
            || host.contains(|c: char| c.is_whitespace() || c.is_control() || c == '/')
        {
            return Err(tr!("Type the database's host as the SSH host knows it."));
        }
        let port = (text(&self.form.port).parse::<u16>().ok()).filter(|p| *p > 0);
        let Some(port) = port else {
            return Err(tr!("The port is a number from 1 to 65535."));
        };
        let user = text(&self.form.user);
        if user.is_empty() {
            return Err(tr!("Type the database account."));
        }
        let database = match text(&self.form.database) {
            // PostgreSQL's own rule.
            d if d.is_empty() => user.clone(),
            d => d,
        };
        let tls = self.wants_tls(cx);
        Ok(Goal {
            host,
            port,
            database,
            user,
            tls,
        })
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Form) {
            return;
        }
        let goal = match self.typed_goal(cx) {
            Ok(g) => g,
            Err(why) => {
                self.said = Some((true, why.into()));
                cx.notify();
                return;
            }
        };
        if let Some(problem) = self.form.password.read(cx).input_problem() {
            self.said = Some((true, crate::secure_input::problem_text(problem).into()));
            cx.notify();
            return;
        }
        let password = (self.form.password).update(cx, |p, cx| p.take_zeroizing(cx));
        let password = (!password.is_empty()).then_some(password);
        self.sign_in(goal, password, cx);
    }

    fn sign_in(&mut self, goal: Goal, password: Option<Zeroizing<String>>, cx: &mut Context<Self>) {
        // Results of another database never stand under this one's name.
        if self.goal.as_ref() != Some(&goal) {
            self.table = None;
            self.tree = Tree::default();
        }
        self.welcome = None;
        self.running = None;
        self.notices.clear();
        self.said = None;
        self.stage = Stage::Connecting;
        self.refocus = true;
        self.password = password.clone();
        self.goal = Some(goal.clone());
        let expected = (self.before.as_ref())
            .filter(|(g, _)| *g == goal)
            .map(|(_, n)| n.clone());
        let scope = self.place(&goal.host, goal.port).pin_scope();
        let open = self.way.opener(goal.host.clone(), goal.port);
        let limits = Limits::new(self.is_prod(cx));
        let way = self.way.clone();
        self._events = cx.spawn(async move |this, cx| {
            let pin = match goal.tls {
                true => {
                    let (host, port) = (goal.host.clone(), goal.port);
                    let looked = cx.background_spawn(async move { pinned(&scope, &host, port) });
                    match looked.await {
                        Ok(p) => p,
                        Err(why) => {
                            let _ = this.update(cx, |v, cx| v.back_to_form(Some(why), cx));
                            return;
                        }
                    }
                }
                false => None,
            };
            let tls = goal.tls.then(|| Tls {
                host: goal.host.clone(),
                trust: Trust::Platform,
                pin,
            });
            let (line, mut events, work) = session(Setup {
                open,
                tls,
                user: goal.user,
                database: goal.database,
                password,
                limits,
                expected,
            });
            way.start(Box::pin(work));
            if this.update(cx, |v, _| v.line = Some(line)).is_err() {
                return;
            }
            let mut ended = false;
            while let Some(e) = events.recv().await {
                ended = matches!(e, Event::Ended { .. } | Event::OtherServer(_));
                if this.update(cx, |v, cx| v.event(e, cx)).is_err() {
                    return;
                }
            }
            if !ended {
                // The task is gone without a word: a fault of ours, which costs this connection and nothing else.
                let _ = this.update(cx, |v, cx| {
                    let running = v.running.is_some();
                    v.ended(
                        tr!("The database connection stopped unexpectedly.").into(),
                        running,
                        cx,
                    )
                });
            }
        });
        cx.notify();
    }

    fn back_to_form(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        self.password = None;
        self.line = None;
        self.stage = Stage::Form;
        self.said = why.map(|w| (true, w));
        self.refocus = true;
        cx.notify();
    }

    /// "Cancel" while it connects.
    fn stop_connecting(&mut self, cx: &mut Context<Self>) {
        self._events = Task::ready(());
        self.back_to_form(None, cx);
    }

    /// Closes the connection by hand; what it brought stays.
    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self._events = Task::ready(());
        self.ended(tr!(ctx = "database tab", "Disconnected.").into(), false, cx);
    }

    fn event(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::SignedIn(w) => {
                self.password = None;
                if let (Some(g), Some(n)) = (&self.goal, &w.identity.system) {
                    self.before = Some((g.clone(), n.clone()));
                }
                self.replica = w.identity.replica;
                self.other_format = false;
                self.welcome = Some(w);
                self.stage = Stage::Ready;
                self.refocus = true;
                self.reload_tree(cx);
            }
            Event::OtherServer(_) => {
                self.before = None;
                self.back_to_form(
                    Some(tr!(safety, "The database server at this address isn't the one from before, or no longer says which one it is. Nothing was run. Connect again if that is right.").into()),
                    cx,
                );
            }
            Event::Page { run, page } => self.page(run, *page, cx),
            Event::Failed { run, why } => {
                let more = self
                    .running
                    .take_if(|r| r.run == run)
                    .is_some_and(|r| r.more);
                if more && let Some(t) = &mut self.table {
                    t.closed = true;
                }
                self.said = Some((true, self.words(&why)));
            }
            Event::Released { run } => {
                if let Some(t) = self.table.as_mut().filter(|t| t.run == run) {
                    t.closed = true;
                }
            }
            Event::Tree { branch, leaves } => {
                self.tree.asked.remove(&branch);
                let leaves = match leaves {
                    Ok(l) => Ok((l.leaves, l.more)),
                    Err(e) => Err(self.words(&e)),
                };
                self.tree.got.insert(branch, leaves);
                self.lay_out_tree();
            }
            Event::CancelSent { run, sent } => {
                if let Some(r) = self.running.as_mut().filter(|r| r.run == run) {
                    r.stop = Some(Some(sent));
                }
            }
            Event::Ended { why, running } => {
                let password = self.password.take();
                match (why, &self.stage) {
                    (Some(Fail::Certificate(f)), Stage::Connecting) => {
                        self.certificate(*f, password, cx)
                    }
                    (Some(w), Stage::Connecting) => {
                        let w = self.words(&w);
                        self.back_to_form(Some(w), cx)
                    }
                    (Some(w), _) => {
                        let w = self.words(&w);
                        self.ended(w, running.is_some(), cx)
                    }
                    (None, _) => {
                        self.ended(tr!(ctx = "database tab", "Disconnected.").into(), false, cx)
                    }
                }
            }
        }
        cx.notify();
    }

    fn ended(&mut self, why: String, running: bool, cx: &mut Context<Self>) {
        self.password = None;
        self.line = None;
        self.running = None;
        self.tree.asked.clear();
        if let Some(t) = &mut self.table {
            t.closed = true;
        }
        let more = match running {
            true => tr!(
                safety,
                "Nobody can say whether the statement ended: the server may still be running it."
            ),
            false => "",
        };
        self.said = Some((true, format!("{why} {more}").trim_end().to_owned()));
        if matches!(self.stage, Stage::Ready) {
            self.stage = Stage::Ended;
        } else if !matches!(self.stage, Stage::Ended) {
            self.stage = Stage::Form;
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- the certificate

    fn certificate(
        &mut self,
        f: CertFailure,
        password: Option<Zeroizing<String>>,
        cx: &mut Context<Self>,
    ) {
        self.line = None;
        self.refocus = true;
        let Some(g) = self.goal.clone() else { return };
        match f {
            CertFailure::Untrusted(info) => {
                self.stage = Stage::Certificate {
                    info: Box::new(info),
                    password,
                    armed: false,
                }
            }
            CertFailure::Changed { pinned, presented } => {
                let address = g.address();
                let what = Changed {
                    scope: self.place(&g.host, g.port).pin_scope(),
                    host: g.host.clone(),
                    port: g.port,
                    file: pins_path(),
                    address: address.clone(),
                    pinned,
                    presented: Box::new(presented),
                    prod: self.is_prod(cx),
                    lead: Box::new(move || {
                        tr!(
                            safety,
                            "The database server at {address} presented another certificate than the one you trusted. Nothing was sent.",
                            address = address
                        )
                    }),
                    windows: false,
                };
                let card = cx.new(|cx| CertReplace::new(what, cx));
                let sub = cx.subscribe(&card, |v: &mut Self, _, ev, cx| {
                    let new = matches!(ev, CertReplaceEvent::Replaced);
                    v.back_to_form(None, cx);
                    v.said = new.then(|| {
                        let t = tr!(safety, "The new certificate is trusted now. Connect again.");
                        (false, t.into())
                    });
                });
                self.stage = Stage::Changed(card, sub);
            }
        }
    }

    /// Trusts the certificate for this way, host and port, and goes on.
    fn trust(&mut self, cx: &mut Context<Self>) {
        let prod = self.is_prod(cx);
        let Stage::Certificate {
            info,
            password,
            armed,
        } = &mut self.stage
        else {
            return;
        };
        if prod && !std::mem::replace(armed, true) {
            cx.notify();
            return;
        }
        let (pin, password) = (CertPin(info.sha256), password.take());
        let Some(g) = self.goal.clone() else { return };
        let scope = self.place(&g.host, g.port).pin_scope();
        self.stage = Stage::Connecting;
        self.password = password;
        self._events = cx.spawn(async move |this, cx| {
            let (host, port) = (g.host.clone(), g.port);
            let done = cx.background_spawn(async move {
                let path = pins_path()
                    .ok_or_else(|| tr!(ctx = "data folder", "no data folder").to_owned())?;
                let mut store = PinStore::open(&path).map_err(|e| e.to_string())?;
                match store.insert_new(&scope, &host, port, pin) {
                    // Something else was trusted meanwhile: the next sign-in says what is what.
                    Ok(_) => Ok(()),
                    Err(e) => Err(e.to_string()),
                }
            });
            let done = done.await;
            let _ = this.update(cx, |v, cx| {
                let password = v.password.take();
                match done {
                    Ok(()) => v.sign_in(g, password, cx),
                    Err(e) => v.back_to_form(
                        Some(tr!(
                            safety,
                            "Couldn't save the trusted certificate: {e}",
                            e = e
                        )),
                        cx,
                    ),
                }
            });
        });
        cx.notify();
    }

    // ---------------------------------------------------------------- statements

    /// Runs the statement in the field, or shows its plan.
    fn run(&mut self, explain: bool, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Ready) || self.running.is_some() {
            return;
        }
        let sql = self.query(cx);
        if let Err(why) = first::check(&sql) {
            self.said = Some((true, refused(why)));
            cx.notify();
            return;
        }
        let run = self.runs + 1;
        let sent = (self.line.as_ref()).is_some_and(|l| l.run(run, sql.clone(), explain));
        if !sent {
            return;
        }
        self.remember(sql);
        self.runs = run;
        self.running = Some(Running {
            run,
            more: false,
            stop: None,
        });
        // The old result doesn't stand below a new statement.
        self.table = None;
        self.said = None;
        self.notices.clear();
        cx.notify();
    }

    fn more(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.table else { return };
        if self.running.is_some() || t.closed || t.end != End::More {
            return;
        }
        let run = t.run;
        if (self.line.as_ref()).is_some_and(|l| l.more(run)) {
            self.running = Some(Running {
                run,
                more: true,
                stop: None,
            });
            self.said = None;
            cx.notify();
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let (Some(r), Some(l)) = (&mut self.running, &self.line)
            && r.stop.is_none()
        {
            r.stop = Some(None);
            l.cancel(r.run);
            cx.notify();
        }
    }

    fn page(&mut self, run: u64, page: myxterm_db::pg::Page, cx: &mut Context<Self>) {
        let Some(running) = self.running.take_if(|r| r.run == run) else {
            return;
        };
        self.replica = page.replica;
        self.other_format |= page.other_format;
        let room = NOTICES.saturating_sub(self.notices.len());
        let left = page.notices.len().saturating_sub(room) + page.more_notices as usize;
        self.notices
            .extend((page.notices.iter().take(room)).map(|n| {
                let (severity, message) = (shown(&n.severity), shown(&n.message));
                format!("{severity}: {message}") // l10n: not-ui the server's words
            }));
        if left > 0 && room > 0 {
            self.notices.push(trn!(
                n = left,
                one = "{n} more notice of the server isn't shown",
                other = "{n} more notices of the server aren't shown"
            ));
        }
        match (running.more, &mut self.table) {
            (true, Some(t)) if t.run == run => {
                Arc::make_mut(&mut t.rows).extend(page.rows);
                t.end = page.end;
            }
            _ => match page.columns {
                Some(columns) => {
                    let widths = page::widths(&columns, &page.rows);
                    self.grid_scroll
                        .scroll_to_item(0, gpui::ScrollStrategy::Top);
                    self.table = Some(Table {
                        run,
                        columns,
                        rows: Arc::new(page.rows),
                        widths,
                        end: page.end,
                        closed: false,
                        at: (0, 0),
                        x: 0.0,
                    });
                }
                None => {
                    // SET and the like: they end with their transaction.
                    let word = match &page.end {
                        End::All(w) => shown(w),
                        _ => String::new(),
                    };
                    self.said = Some((
                        false,
                        tr!(
                            "Done: {word}. It has no result, and it is undone already: each statement here runs alone and nothing of it stays.",
                            word = word
                        ),
                    ));
                }
            },
        }
        cx.notify();
    }

    fn remember(&mut self, sql: String) {
        self.back = None;
        if self.history.back() != Some(&sql) {
            self.history.push_back(sql);
        }
        while self.history.len() > HISTORY
            || self.history.len() > 1
                && self.history.iter().map(String::len).sum::<usize>() > HISTORY_BYTES
        {
            self.history.pop_front();
        }
    }

    // ---------------------------------------------------------------- the tree

    fn found(&self, cx: &App) -> String {
        self.find.read(cx).text().trim().to_owned()
    }

    fn ask(&mut self, branch: Branch) {
        if self.tree.asked.contains(&branch) {
            return;
        }
        if (self.line.as_ref()).is_some_and(|l| l.tree(branch.clone())) {
            self.tree.asked.insert(branch);
        }
    }

    /// Everything that is open, again.
    fn reload_tree(&mut self, cx: &mut Context<Self>) {
        self.tree.got.clear();
        self.ask(Branch::Schemas);
        let open: Vec<Node> = self.tree.open.iter().cloned().collect();
        let find = self.found(cx);
        self.tree.found_word = find.clone();
        for n in open {
            for b in branches(&n, &find) {
                self.ask(b);
            }
        }
        self.lay_out_tree();
        cx.notify();
    }

    fn toggle(&mut self, node: Node, cx: &mut Context<Self>) {
        if !self.tree.open.remove(&node) {
            for b in branches(&node, &self.tree.found_word.clone()) {
                if !matches!(self.tree.got.get(&b), Some(Ok(_))) {
                    self.ask(b);
                }
            }
            self.tree.open.insert(node);
        }
        self.lay_out_tree();
        cx.notify();
    }

    /// The statement that shows a table's rows: into the field, never run from here.
    fn look(&mut self, schema: &str, relation: &str, cx: &mut Context<Self>) {
        let Some(sql) = myxterm_db::tree::look(schema, relation) else {
            return;
        };
        let typed = self.query(cx);
        if !typed.trim().is_empty() && typed != sql {
            self.remember(typed);
        }
        self.set_query(&sql, cx);
        self.refocus = true;
        cx.notify();
    }

    fn lay_out_tree(&mut self) {
        let t = &self.tree;
        let says = |deep, text: &str, bad| Twig {
            deep,
            icon: "",
            name: text.to_owned(),
            more: String::new(),
            node: None,
            says: Some(bad),
        };
        let mut v = Vec::new();
        // Under each opened name: its lines, or why there are none.
        let find = t.found_word.clone();
        let fill = |deep: usize, b: &Branch, v: &mut Vec<Twig>| -> Vec<Leaf> {
            match t.got.get(b) {
                Some(Ok((l, more))) => {
                    if l.is_empty() && !matches!(b, Branch::Indexes { .. }) {
                        v.push(says(
                            deep,
                            tr!(ctx = "database tree", "Nothing here"),
                            false,
                        ));
                    }
                    if *more {
                        let text = tr!(
                            "The first {n} are shown: search for a name.",
                            n = myxterm_db::tree::MOST
                        );
                        v.push(says(deep, &text, false));
                    }
                    l.clone()
                }
                Some(Err(e)) => {
                    v.push(says(deep, e, true));
                    Vec::new()
                }
                None => {
                    if t.asked.contains(b) {
                        v.push(says(
                            deep,
                            tr!(ctx = "database tree", "Reading\u{2026}"),
                            false,
                        ));
                    }
                    Vec::new()
                }
            }
        };
        for s in fill(0, &Branch::Schemas, &mut v) {
            let Leaf::Schema { name, .. } = s else {
                continue;
            };
            let node = Node::Schema(name.clone());
            let open = t.open.contains(&node);
            v.push(twig(0, "folder", &name, String::new(), Some(node.clone())));
            if !open {
                continue;
            }
            for b in branches(&node, &find) {
                for r in fill(1, &b, &mut v) {
                    let Leaf::Relation {
                        name: rel,
                        rows,
                        kind,
                    } = r
                    else {
                        continue;
                    };
                    let node = Node::Relation(name.clone(), rel.clone());
                    let open = t.open.contains(&node);
                    v.push(twig(
                        1,
                        "grid",
                        &rel,
                        page::kind_words(kind, rows),
                        Some(node.clone()),
                    ));
                    if !open {
                        continue;
                    }
                    for b in branches(&node, &find) {
                        for l in fill(2, &b, &mut v) {
                            match l {
                                Leaf::Column {
                                    name,
                                    kind,
                                    required,
                                    key,
                                } => {
                                    let mut more = shown(&kind);
                                    if key {
                                        more += &format!(
                                            " \u{b7} {}",
                                            tr!(ctx = "database column", "key")
                                        );
                                    } else if required {
                                        more += " \u{b7} NOT NULL"; // l10n: not-ui SQL
                                    }
                                    v.push(twig(
                                        2,
                                        if key { "key" } else { "" },
                                        &name,
                                        more,
                                        None,
                                    ));
                                }
                                Leaf::Index { name, is } => {
                                    v.push(twig(2, "link", &name, shown(&is), None))
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        self.tree.at = self.tree.at.min(v.len().saturating_sub(1));
        self.tree.lines = v;
    }

    // ---------------------------------------------------------------- taking rows along

    fn rows_for_use(&self) -> Option<(Vec<Column>, Arc<Vec<Row>>, myxterm_db::out::How)> {
        use myxterm_db::out::How;
        let t = self.table.as_ref()?;
        let how = if self.stored { How::Stored } else { How::Safe };
        Some((t.columns.clone(), t.rows.clone(), how))
    }

    /// The loaded rows into the clipboard.
    fn copy_rows(&mut self, cx: &mut Context<Self>) {
        let Some((columns, rows, how)) = self.rows_for_use() else {
            return;
        };
        self._saving = cx.spawn(async move |this, cx| {
            let made = cx.background_spawn(async move {
                let text = myxterm_db::out::tsv(&columns, &rows, how);
                (text, rows.len(), myxterm_db::out::cut_cells(&rows))
            });
            let (text, n, cut) = made.await;
            let _ = this.update(cx, |v, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                let done = trn!(n = n, one = "{n} row copied.", other = "{n} rows copied.");
                v.took(done, cut, cx);
            });
        });
    }

    /// The loaded rows into a file, which is there complete or not at all.
    fn save_rows(&mut self, cx: &mut Context<Self>) {
        let Some((columns, rows, how)) = self.rows_for_use() else {
            return;
        };
        let dir = crate::platform::home_dir().unwrap_or_else(std::env::temp_dir);
        let to = cx.prompt_for_new_path(&dir, Some("result.csv")); // l10n: not-ui a file name
        self._saving = cx.spawn(async move |this, cx| {
            let path = match to.await {
                Ok(Ok(Some(p))) => p,
                Ok(Err(e)) => {
                    let why = tr!("Couldn't open the save dialog: {e}", e = e);
                    let _ = this.update(cx, |v, cx| {
                        v.said = Some((true, why));
                        cx.notify();
                    });
                    return;
                }
                _ => return,
            };
            let made = cx.background_spawn(async move {
                let done = myxterm_sessionlog::save_atomic(&path, |w| {
                    myxterm_db::out::csv(w, &columns, &rows, how)
                });
                let cut = myxterm_db::out::cut_cells(&rows);
                (done, path, rows.len(), cut)
            });
            let (done, path, n, cut) = made.await;
            let path = path.display().to_string();
            let _ = this.update(cx, |v, cx| match done {
                Ok(()) => {
                    let done = trn!(
                        n = n,
                        one = "{n} row saved to {path}.",
                        other = "{n} rows saved to {path}.",
                        path = path
                    );
                    v.took(done, cut, cx);
                }
                Err(e) => {
                    v.said = Some((true, tr!("Couldn't save {path}: {e}", path = path, e = e)));
                    cx.notify();
                }
            });
        });
    }

    fn took(&mut self, mut done: String, cut: usize, cx: &mut Context<Self>) {
        if cut > 0 {
            done += " ";
            done += &trn!(
                n = cut,
                one = "{n} long value is cut: only its beginning was loaded.",
                other = "{n} long values are cut: only their beginning was loaded."
            );
        }
        self.said = Some((cut > 0, done));
        cx.notify();
    }

    // ---------------------------------------------------------------- words

    fn words(&self, f: &Fail) -> String {
        use std::io::ErrorKind as Io;
        let host = self.via.as_str();
        let address = self.goal.as_ref().map(Goal::address).unwrap_or_default();
        let stopped = || {
            tr!(
                "Stopped, by you or by the limit of {n} seconds.",
                n = Limits::new(false).statement.as_secs()
            )
        };
        match f {
            Fail::Lost(Io::PermissionDenied) => tr!(
                "The SSH server of {host} doesn't let connections through to other addresses (AllowTcpForwarding or PermitOpen in its settings).",
                host = host
            ),
            Fail::Lost(Io::ConnectionRefused) => tr!(
                "{host} couldn't reach {address}.",
                host = host,
                address = address
            ),
            Fail::Lost(Io::NotConnected) => tr!(
                "The SSH connection to {host} that this tab used has ended. Open the database again from a connected terminal.",
                host = host
            ),
            Fail::Lost(_) => tr!("The connection to the database ended.").into(),
            Fail::NoTls => tr!(safety, "The database server doesn't offer encryption (TLS). Nothing was sent.").into(),
            Fail::Certificate(_) => tr!(safety, "The certificate of the database server isn't trusted.").into(),
            Fail::Handshake(e) => tr!("The encrypted connection couldn't be set up: {e}", e = shown(e)),
            Fail::Planted => tr!(safety, "Something on the way put data in front of the encryption. The connection was closed; nothing was sent.").into(),
            Fail::Between => tr!(safety, "The database server speaks as if this connection were encrypted, but it isn't: something on the way may have taken the encryption off. Nothing was sent. Turn encryption on.").into(),
            Fail::Method(m) => {
                let way = match m {
                    Method::Clear => tr!("in clear text"),
                    Method::Md5 => tr!("as an MD5 value, which is as good as the password"),
                    Method::Other(_) => tr!("in a way MyXterm doesn't know"),
                };
                tr!(safety, "The database server wants the password {way}. MyXterm signs in with SCRAM-SHA-256 only. Nothing was sent.", way = way)
            }
            Fail::PasswordWanted => tr!("The database server wants a password.").into(),
            Fail::NotProven => tr!(safety, "The database server couldn't prove that it knows this password: it may not be the one you think. The connection was closed.").into(),
            Fail::Server(e) => {
                let mut s = tr!(
                    "The database says: {message}",
                    message = shown(&e.message)
                );
                for more in [&e.detail, &e.hint] {
                    if !more.is_empty() {
                        s += "\n";
                        s += &shown(more);
                    }
                }
                if let Some(p) = e.position {
                    s += "\n";
                    s += &tr!("At character {n} of the statement.", n = p);
                }
                if e.is_cancelled() {
                    s = stopped();
                } else if e.is_read_only() {
                    s += "\n";
                    s += tr!(safety, "This tab only reads.");
                }
                s
            }
            Fail::Protocol(_) => tr!("The answer wasn't one of a PostgreSQL server that MyXterm understands. The connection was closed.").into(),
            Fail::TooBig => tr!("The answer is larger than MyXterm takes. The connection was closed.").into(),
            Fail::Timeout => tr!("The database didn't answer in time.").into(),
            Fail::NotReadOnly => tr!(safety, "The database didn't confirm that it only reads. The connection was closed; the statement wasn't sent.").into(),
            Fail::Changed => tr!(safety, "Another database server or account answered than at the sign-in. The connection was closed; the statement wasn't sent.").into(),
            Fail::Escaped => tr!(safety, "The statement ended its transaction by itself, so nobody can say that it is undone. Look on the server what it left. The connection was closed.").into(),
            Fail::TooOld(v) => tr!("This is PostgreSQL {version}. MyXterm needs version 10 or newer.", version = v),
            Fail::Refused(r) => refused(*r),
            Fail::NotNow => tr!("This result is closed: run the statement again.").into(),
            Fail::Stopped => stopped(),
        }
    }

    /// Whom the server says it is, for the strip.
    fn sign_in_words(&self) -> Option<(bool, &'static str)> {
        let w = self.welcome.as_ref()?;
        let tls = self.goal.as_ref()?.tls;
        Some(match (w.sign_in, tls) {
            (SignIn::NotAsked, _) => (
                true,
                tr!(
                    safety,
                    "The server asked for no password: it hasn't proved who it is."
                ),
            ),
            (SignIn::Bound, _) => (
                false,
                tr!("Encrypted; the sign-in is tied to the server's certificate."),
            ),
            (SignIn::Proven, true) => (false, tr!("Encrypted.")),
            (SignIn::Proven, false) => (
                false,
                tr!("Encrypted by SSH up to its host, not from there to the database."),
            ),
        })
    }
}

fn refused(r: Refused) -> String {
    match r {
        Refused::Copy => tr!("COPY isn't run here: it is about files on the server. Use Save as CSV for the rows you see."),
        Refused::Prepare => tr!(safety, "PREPARE isn't run here: what it leaves on the server would stay there after this tab is closed."),
        Refused::Transaction => tr!("Each statement runs in a transaction of its own, which only reads and is always undone: BEGIN, COMMIT and the like aren't needed."),
        Refused::Nothing => tr!("Type a statement."),
        Refused::Explain => tr!("The statement begins with EXPLAIN already: run it."),
        Refused::Unfit => tr!("The statement is longer than 1 MB or has a NUL character in it."),
    }
    .into()
}

fn twig(deep: usize, icon: &'static str, name: &str, more: String, node: Option<Node>) -> Twig {
    Twig {
        deep,
        icon,
        name: shown(name),
        more,
        node,
        says: None,
    }
}

/// What is asked when a name is opened.
fn branches(n: &Node, find: &str) -> Vec<Branch> {
    match n {
        Node::Schema(schema) => vec![Branch::Relations {
            schema: schema.clone(),
            find: find.to_owned(),
        }],
        Node::Relation(schema, relation) => {
            let (schema, relation) = (schema.clone(), relation.clone());
            vec![
                Branch::Columns {
                    schema: schema.clone(),
                    relation: relation.clone(),
                },
                Branch::Indexes { schema, relation },
            ]
        }
    }
}

/// The certificate that is trusted for this way, or why nobody can say.
fn pinned(scope: &str, host: &str, port: u16) -> Result<Option<CertPin>, String> {
    let Some(path) = pins_path() else {
        return Ok(None);
    };
    match PinStore::open(&path) {
        Err(e) => Err(crate::rdp_view::pins_unreadable_text(
            &path,
            &e.to_string(),
            host,
            port,
        )),
        Ok(s) => match s.lookup(scope, host, port) {
            Lookup::Pinned(p) => Ok(Some(p)),
            Lookup::Unpinned => Ok(None),
            Lookup::Damaged { line } => {
                Err(crate::rdp_view::pin_damaged_text(&path, line, host, port))
            }
        },
    }
}

impl Workspace {
    /// "Database of this host…": a new tab with an empty form, on the connection of the terminal in front.
    pub(super) fn open_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let not_ssh = tr!("A database can be opened from an SSH tab.");
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_in(window)) else {
            self.banner = Some(not_ssh.to_owned());
            cx.notify();
            return;
        };
        let pane = t.pane();
        let why = {
            let link = self.containers_link(pane);
            tmux_view::unavailable(pane, link.as_deref(), not_ssh, cx)
        };
        let way = match (why, &pane.link) {
            (None, Some(l)) => l.through().map_err(|e| match e {
                NotThrough::NotUp => tr!("The terminal isn't signed in yet."),
                NotThrough::KeyReplaced => tr!(
                    safety,
                    "The host's key was replaced just now: connect the terminal again first."
                ),
            }),
            (why, _) => Err(why.unwrap_or(not_ssh)),
        };
        let (session, env) = (pane.session.clone(), self.pane_env(pane, cx));
        match way {
            Ok(way) => self.open_database_on(session, env, Arc::new(way), window, cx),
            Err(why) => {
                self.banner = Some(why.to_owned());
                cx.notify();
            }
        }
    }

    fn open_database_on(
        &mut self,
        session: Option<String>,
        env: Option<String>,
        way: Arc<dyn Way>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = cx.weak_entity();
        let view = cx.new(|cx| DbView::new(ws, session, env, way, cx));
        let i = self.push_tab(MAIN_STRIP, Tab::Db(view));
        self.activate(i, window, cx);
    }
}

#[cfg(test)]
#[path = "db_view_tests.rs"]
pub(super) mod tests;
