//! The text of the close confirmation (TERM-105 close guard; UI_SPEC §5 "close confirms with host name";
//! APP_REVIEW_R1 #14). Pure, so every wording is tested without a window: the sheet that is the last check before
//! a disconnect names the hosts it disconnects, their environment and how many sessions end.

use crate::lang::{and_list, sentences};
use crate::workspace::{env_label, env_style, most_severe_env};
use myxterm_l10n::{tr, trn};

/// At most this many host lines; the rest are counted ("and 3 more"). Quitting with 100 tabs stays one sheet.
pub(crate) const MAX_HOST_LINES: usize = 6;

/// A remote connection a close ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Remote {
    /// What the title calls it: the saved session's name, else the host.
    pub name: String,
    /// `user@host[:port]` (or the port / host the connection uses for serial and Telnet).
    pub address: String,
    /// The jump chain (`a,b`), nearest first, when there is one.
    pub jump: Option<String>,
}

/// One live (not exited) pane that the close ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LivePane {
    /// `None`: a local shell.
    pub remote: Option<Remote>,
    /// The environment of *this pane's* session (`prod`, `staging`, ...), never the tab's aggregate.
    pub env: Option<String>,
    /// An elevated local shell (issue #360): the sheet carries the ADMIN tag. Whether the close asks follows the
    /// general local-shell rule (review M5); ADMIN adds no confirmation of its own.
    pub admin: bool,
}

/// What is being closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    Pane,
    /// One tab, with its title.
    Tab(String),
    /// Several tabs.
    Tabs(usize),
    /// Quitting the app.
    Quit,
}

/// One line of the host list: environment, `user@host`, jump chain, and how many of the closing panes use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostLine {
    pub env: Option<String>,
    pub address: String,
    pub jump: Option<String>,
    pub panes: usize,
}

impl HostLine {
    /// `user@host via a,b (2 panes)` as plain text (the sheet draws the same facts with the hop-chain component).
    #[cfg(test)]
    pub fn text(&self) -> String {
        let mut s = self.address.clone();
        if let Some(j) = &self.jump {
            s.push_str(" via ");
            s.push_str(j);
        }
        if self.panes > 1 {
            s.push_str(&format!(" ({} panes)", self.panes));
        }
        s
    }
}

/// The sheet's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sheet {
    pub title: String,
    pub body: String,
    /// Every distinct remote target, in pane order (empty for a local-only close).
    pub hosts: Vec<HostLine>,
    /// Host lines not shown (beyond [`MAX_HOST_LINES`]).
    pub more: usize,
    /// After the list: local shells closing too, and what stops.
    pub tail: String,
    /// A PROD session is among the live panes (filled PROD plate, red border and confirm button, no keyboard default).
    pub prod: bool,
    /// ADMIN shells among the live panes (issue #360): the ADMIN tag on the sheet, and the count in words.
    pub admin: usize,
    /// The English title, body and tail when the words above include a translation no native reader reviewed yet
    /// (review M7): the sheet shows them under the draft. Set by [`shown`]; `None` in English.
    pub original: Option<Box<Original>>,
}

/// The English words of a sheet shown in an unreviewed translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Original {
    pub title: String,
    pub body: String,
    pub tail: String,
}

/// More sentences after the list.
pub(crate) fn with_more(mut s: Sheet, more: Vec<String>) -> Sheet {
    for m in more {
        s.tail = match s.tail.is_empty() {
            true => m,
            false => sentences(&s.tail, &m),
        };
    }
    s
}

/// Builds a sheet for the screen: with its English original when a draft translation is in it (review M7).
pub(crate) fn shown(build: impl FnMut() -> Sheet) -> Sheet {
    let m = myxterm_l10n::modal(build);
    let mut s = m.text;
    s.original = m.original.map(|o| {
        Box::new(Original {
            title: o.title,
            body: o.body,
            tail: o.tail,
        })
    });
    s
}

/// The confirm verb of a sheet's title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Close,
    Disconnect,
}

/// "Close “x”?" / "Close “x” (PROD)?" (and Disconnect): the plate word is English in every language.
fn title_named(verb: Verb, name: &str, env: Option<&str>) -> String {
    match (verb, env) {
        (Verb::Close, None) => tr!(safety, "Close \u{201c}{name}\u{201d}?", name = name),
        (Verb::Close, Some(env)) => tr!(
            safety,
            "Close \u{201c}{name}\u{201d} ({env})?",
            name = name,
            env = env
        ),
        (Verb::Disconnect, None) => tr!(safety, "Disconnect \u{201c}{name}\u{201d}?", name = name),
        (Verb::Disconnect, Some(env)) => tr!(
            safety,
            "Disconnect \u{201c}{name}\u{201d} ({env})?",
            name = name,
            env = env
        ),
    }
}

/// "Close “x” and 2 other hosts (PROD)?" (and Disconnect).
fn title_hosts(verb: Verb, name: &str, others: usize, env: Option<&str>) -> String {
    match (verb, env) {
        (Verb::Close, None) => trn!(
            safety,
            n = others,
            one = "Close \u{201c}{name}\u{201d} and {n} other host?",
            other = "Close \u{201c}{name}\u{201d} and {n} other hosts?",
            name = name
        ),
        (Verb::Close, Some(env)) => trn!(
            safety,
            n = others,
            one = "Close \u{201c}{name}\u{201d} and {n} other host ({env})?",
            other = "Close \u{201c}{name}\u{201d} and {n} other hosts ({env})?",
            name = name,
            env = env
        ),
        (Verb::Disconnect, None) => trn!(
            safety,
            n = others,
            one = "Disconnect \u{201c}{name}\u{201d} and {n} other host?",
            other = "Disconnect \u{201c}{name}\u{201d} and {n} other hosts?",
            name = name
        ),
        (Verb::Disconnect, Some(env)) => trn!(
            safety,
            n = others,
            one = "Disconnect \u{201c}{name}\u{201d} and {n} other host ({env})?",
            other = "Disconnect \u{201c}{name}\u{201d} and {n} other hosts ({env})?",
            name = name,
            env = env
        ),
    }
}

/// "Close 3 tabs?" / "Close 3 tabs (PROD)?".
fn title_tabs(n: usize, env: Option<&str>) -> String {
    match env {
        None => trn!(
            safety,
            n = n,
            one = "Close {n} tab?",
            other = "Close {n} tabs?"
        ),
        Some(env) => trn!(
            safety,
            n = n,
            one = "Close {n} tab ({env})?",
            other = "Close {n} tabs ({env})?",
            env = env
        ),
    }
}

/// "Close MyXterm?" / "Close MyXterm (PROD)?".
fn title_app(env: Option<&str>) -> String {
    match env {
        None => tr!(safety, "Close MyXterm?").to_owned(),
        Some(env) => tr!(safety, "Close MyXterm ({env})?", env = env),
    }
}

/// The title of a close with nothing remote in it (or nothing live, only runs).
fn title_of(verb: Verb, scope: &Scope) -> String {
    match scope {
        Scope::Pane if verb == Verb::Close => tr!(safety, "Close this pane?").to_owned(),
        Scope::Pane => tr!(safety, "Disconnect this pane?").to_owned(),
        Scope::Tab(t) => title_named(verb, t, None),
        Scope::Tabs(n) => title_tabs(*n, None),
        Scope::Quit => title_app(None),
    }
}

pub(crate) fn is_prod(env: Option<&str>) -> bool {
    env_style(env).is_some_and(|(col, _)| col == crate::theme::color::PROD)
}

/// What else rides on the connections a Disconnect ends (tab menu): it stops with them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sharing {
    /// Panes of the tab whose Files panel is open on their connection.
    pub files: usize,
    /// Commander tabs over those connections, by title.
    pub commanders: Vec<String>,
    /// Transfers in flight on those connections (cancelled; partial files removed).
    pub transfers: usize,
    /// File operations in flight (delete, move, permissions …): they stop part-way.
    pub operations: usize,
    /// Syslog messages that were received and not saved: they are gone with the page.
    pub messages: usize,
    /// The PROD hosts some of the transfers and operations run on (closing and quitting only).
    pub prod: Vec<String>,
    /// Running tunnels (only quitting stops them: they never stop with a tab; BUG-064).
    pub tunnels: usize,
    /// AI agent requests waiting for a decision (MCP-001 step 3e): quitting withdraws them.
    pub agents_waiting: usize,
    /// AI agent commands connecting or running: quitting disconnects them, and the command may keep running on the
    /// host (review 3e S10; design 6.2).
    pub agents_running: usize,
}

impl Sharing {
    pub fn is_empty(&self) -> bool {
        self.files == 0
            && self.commanders.is_empty()
            && self.transfers == 0
            && self.operations == 0
            && self.messages == 0
            && self.tunnels == 0
            && self.agents_waiting == 0
            && self.agents_running == 0
    }

    /// Something is cut off. A Commander tab alone is no reason to ask: over a tab of tmux it goes on while another tab
    /// of the session is open.
    pub fn cuts_off(&self) -> bool {
        self.transfers + self.operations + self.messages > 0
    }

    /// "the Files panel, Commander “x” and 2 transfers in progress": what stops, in one phrase.
    pub(crate) fn phrase(&self) -> String {
        let mut parts = Vec::new();
        if self.files == 1 {
            parts.push(tr!(safety, "the Files panel").to_owned());
        } else if self.files > 1 {
            parts.push(trn!(
                safety,
                n = self.files,
                one = "{n} Files panel",
                other = "{n} Files panels"
            ));
        }
        for c in &self.commanders {
            parts.push(tr!(
                safety,
                "the Commander tab \u{201c}{title}\u{201d}",
                title = c
            ));
        }
        if self.transfers > 0 {
            parts.push(trn!(
                safety,
                n = self.transfers,
                one = "{n} transfer in progress (cancelled, partial files removed)",
                other = "{n} transfers in progress (cancelled, partial files removed)"
            ));
        }
        if self.operations > 0 {
            parts.push(trn!(
                safety,
                n = self.operations,
                one = "{n} file operation in progress (stops part-way)",
                other = "{n} file operations in progress (stops part-way)"
            ));
        }
        if self.messages > 0 {
            parts.push(trn!(
                safety,
                n = self.messages,
                one = "{n} received syslog message (not saved)",
                other = "{n} received syslog messages (not saved)"
            ));
        }
        if self.tunnels > 0 {
            parts.push(trn!(
                safety,
                n = self.tunnels,
                one = "{n} running tunnel (connections through it drop)",
                other = "{n} running tunnels (connections through them drop)"
            ));
        }
        if self.agents_waiting > 0 {
            parts.push(trn!(
                safety,
                n = self.agents_waiting,
                one = "{n} AI agent request waiting for you (withdrawn)",
                other = "{n} AI agent requests waiting for you (withdrawn)"
            ));
        }
        if self.agents_running > 0 {
            parts.push(trn!(
                safety,
                n = self.agents_running,
                one = "{n} AI agent command running (disconnected; it may keep running on the host)",
                other = "{n} AI agent commands running (disconnected; they may keep running on the host)"
            ));
        }
        and_list(parts)
    }
}

/// What is lost or ends when MyXterm quits, by kind (`Workspace::quit_loses`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct QuitLoses {
    /// A session's detail that is being edited.
    pub detail: bool,
    /// Texts in editor tabs that aren't saved.
    pub texts: usize,
    /// Edited copies of remote files that aren't uploaded.
    pub copies: usize,
    pub sessions: usize,
    /// "Run on hosts" that is going on.
    pub runs: usize,
    pub work: Sharing,
    /// The sheet with the sessions and `work` is shown: that depends on the settings.
    pub asks: bool,
}

impl QuitLoses {
    pub fn files(&self) -> bool {
        self.texts + self.copies > 0
    }

    /// All of it in one phrase, counts only: whoever stands at a locked MyXterm reads it. Empty: nothing is lost.
    pub fn phrase(&self) -> String {
        let mut parts = Vec::new();
        if self.detail {
            parts.push(tr!(safety, "an edited session (not saved)").to_owned());
        }
        if self.texts > 0 {
            parts.push(trn!(
                safety,
                n = self.texts,
                one = "{n} file in an editor tab (not saved)",
                other = "{n} files in editor tabs (not saved)"
            ));
        }
        if self.copies > 0 {
            parts.push(trn!(
                safety,
                n = self.copies,
                one = "{n} edited copy of a remote file (not uploaded)",
                other = "{n} edited copies of remote files (not uploaded)"
            ));
        }
        if self.sessions > 0 {
            parts.push(trn!(
                safety,
                n = self.sessions,
                one = "{n} open session",
                other = "{n} open sessions"
            ));
        }
        if self.runs > 0 {
            parts.push(trn!(
                safety,
                n = self.runs,
                one = "{n} command still running on hosts",
                other = "{n} commands still running on hosts"
            ));
        }
        let work = Sharing {
            commanders: Vec::new(),
            ..self.work.clone()
        };
        if !work.is_empty() {
            parts.push(work.phrase());
        }
        and_list(parts)
    }
}

/// "Also stops: …."
fn also_stops(stops: &str) -> String {
    tr!(safety, "Also stops: {stops}.", stops = stops)
}

/// Whether a Disconnect asks first: when something else shares the connection (it would stop without warning),
/// always for PROD (UI_SPEC §5: the host is named before it is cut off), and whenever it ends more than one session.
/// Otherwise (one non-PROD session, nothing riding on it) it disconnects at once. That is the owner's trade
/// (TAB_MENU_R2 M2): a program running in that one session ends without a question, as a typed `exit` would; the tab,
/// its output and Reconnect stay.
pub(crate) fn disconnect_asks(live: &[LivePane], sharing: &Sharing) -> bool {
    !sharing.is_empty() || live.len() > 1 || live.iter().any(|p| is_prod(p.env.as_deref()))
}

/// The Disconnect confirmation (tab menu): the hosts it disconnects, that the tab stays, and exactly what else stops.
pub(crate) fn disconnect_sheet(tab: &str, live: &[LivePane], sharing: &Sharing) -> Sheet {
    // Same names, plates and host lines as Close; the verb and the consequences differ.
    let mut s = with_admin(
        sheet_of(Verb::Disconnect, &Scope::Tab(tab.to_string()), live),
        live,
    );
    let n = live.iter().filter(|p| p.remote.is_some()).count();
    s.body = if n == 0 {
        tr!(safety, "The session has already ended.").to_owned()
    } else {
        trn!(
            safety,
            n = n,
            one = "{n} remote session will end, with anything still running in it. The tab stays open with its output and Reconnect:",
            other = "{n} remote sessions will end, with anything still running in them. The tab stays open with its output and Reconnect:"
        )
    };
    let stops = sharing.phrase();
    s.tail = if stops.is_empty() {
        String::new()
    } else {
        also_stops(&stops)
    };
    s
}

/// "2 runs on hosts in progress are cancelled."
pub(crate) fn runs_cancelled(runs: usize) -> String {
    trn!(
        safety,
        n = runs,
        one = "{n} run on hosts in progress is cancelled.",
        other = "{n} runs on hosts in progress are cancelled."
    )
}

/// [`sheet`] for a close that also cancels `runs` running "Run on hosts" jobs (TAB_MENU_R1 S2: a bulk close must
/// say so, even when the run is the only live thing in it).
pub(crate) fn sheet_with_runs(scope: &Scope, live: &[LivePane], runs: usize) -> Sheet {
    if runs == 0 {
        return sheet(scope, live);
    }
    let cancelled = runs_cancelled(runs);
    if live.is_empty() {
        return Sheet {
            title: title_of(Verb::Close, scope),
            body: cancelled,
            hosts: Vec::new(),
            more: 0,
            tail: String::new(),
            prod: false,
            admin: 0,
            original: None,
        };
    }
    let mut s = sheet(scope, live);
    if s.tail.is_empty() {
        s.body = sentences(&s.body, &cancelled);
    } else {
        s.tail = sentences(&s.tail, &cancelled);
    }
    s
}

/// The sheet for closing FTP and S3 tabs with `work` transfers and file operations in progress: they end with the tab's own
/// connection (one over an SSH tab goes on in that tab).
pub(crate) fn with_files_work(mut s: Sheet, work: usize) -> Sheet {
    if work == 0 {
        return s;
    }
    let ends = trn!(
        safety,
        n = work,
        one = "{n} transfer or file operation in progress stops part-way; an incomplete file or upload may stay on the server.",
        other = "{n} transfers or file operations in progress stop part-way; incomplete files or uploads may stay on the server."
    );
    s.tail = if s.tail.is_empty() {
        ends
    } else {
        sentences(&s.tail, &ends)
    };
    s
}

/// The sheet for closing tabs that are the only ones to know of parts of unfinished uploads: `names` of the files, of
/// `all` there are.
pub(crate) fn with_leftovers(mut s: Sheet, mut names: Vec<String>, all: usize) -> Sheet {
    if all == 0 {
        return s;
    }
    if all > names.len() {
        let n = all - names.len();
        names.push(trn!(
            ctx = "file names",
            n = n,
            one = "{n} more",
            other = "{n} more"
        ));
    }
    let stays = trn!(
        safety,
        n = all,
        one = "Parts of {n} unfinished upload stay on the server and take paid space there, unless a last try while closing removes them: {names}.",
        other = "Parts of {n} unfinished uploads stay on the server and take paid space there, unless a last try while closing removes them: {names}.",
        names = and_list(names)
    );
    s.tail = if s.tail.is_empty() {
        stays
    } else {
        sentences(&s.tail, &stays)
    };
    s
}

/// `s`, and what else stops with it.
pub(crate) fn also(mut s: Sheet, work: &Sharing) -> Sheet {
    let stops = work.phrase();
    if !stops.is_empty() {
        let also = also_stops(&stops);
        s.tail = if s.tail.is_empty() {
            also
        } else {
            sentences(&s.tail, &also)
        };
    }
    name_prod(s, work)
}

/// The PROD hosts of `work` are named, also where the list has only live sessions or none (UI_SPEC §5).
fn name_prod(mut s: Sheet, work: &Sharing) -> Sheet {
    let mut hosts = work.prod.clone();
    hosts.sort();
    hosts.dedup();
    if hosts.is_empty() {
        return s;
    }
    s.prod = true;
    let on = tr!(safety, "On PROD: {hosts}.", hosts = and_list(hosts));
    s.tail = if s.tail.is_empty() {
        on
    } else {
        sentences(&s.tail, &on)
    };
    s
}

/// The Quit confirmation: [`sheet_with_runs`] plus what else quitting stops, the running tunnels, transfers and file
/// operations (BUG-064: they stopped without a question when nothing else was live). `work` alone makes Quit ask.
pub(crate) fn quit_sheet(live: &[LivePane], runs: usize, work: &Sharing) -> Sheet {
    if live.is_empty() && runs == 0 {
        let body = tr!(safety, "Quitting stops {stops}.", stops = work.phrase());
        return plain(tr!(safety, "Quit MyXterm?").to_owned(), body, work);
    }
    also(sheet_with_runs(&Scope::Quit, live, runs), work)
}

/// The question before closing `scope`: what is live in it (`live`, `runs`), and what its Files still do (`work`).
pub(crate) fn sheet_with_work(
    scope: &Scope,
    live: &[LivePane],
    runs: usize,
    work: &Sharing,
) -> Sheet {
    if live.is_empty() && runs == 0 {
        let body = tr!(safety, "Closing stops {stops}.", stops = work.phrase());
        return plain(title_of(Verb::Close, scope), body, work);
    }
    also(sheet_with_runs(scope, live, runs), work)
}

/// A sheet without a list of sessions. The question stays open when the last of `work` has ended meanwhile.
fn plain(title: String, body: String, work: &Sharing) -> Sheet {
    let s = Sheet {
        title,
        body: if work.is_empty() {
            tr!(safety, "Nothing is running there any more.").to_owned()
        } else {
            body
        },
        hosts: Vec::new(),
        more: 0,
        tail: String::new(),
        prod: false,
        admin: 0,
        original: None,
    };
    name_prod(s, work)
}

/// Builds the confirmation for closing `scope`, which holds the live panes `live` (at least one; a close with
/// nothing live doesn't ask). A local-only close keeps the original wording; a close that disconnects remote
/// sessions names them.
pub(crate) fn sheet(scope: &Scope, live: &[LivePane]) -> Sheet {
    with_admin(sheet_of(Verb::Close, scope, live), live)
}

/// Adds the ADMIN count (issue #360) to a sheet.
fn with_admin(mut s: Sheet, live: &[LivePane]) -> Sheet {
    s.admin = live.iter().filter(|p| p.admin).count();
    if s.admin > 0 {
        let line = trn!(
            safety,
            n = s.admin,
            one = "{n} of them is a shell running with administrator rights ({admin}).",
            other = "{n} of them are shells running with administrator rights ({admin}).",
            admin = crate::admin::TAG
        );
        if s.tail.is_empty() {
            s.body = sentences(&s.body, &line);
        } else {
            s.tail = sentences(&s.tail, &line);
        }
    }
    s
}

fn sheet_of(verb: Verb, scope: &Scope, live: &[LivePane]) -> Sheet {
    let prod = live.iter().any(|p| is_prod(p.env.as_deref()));
    let remotes: Vec<(&Remote, Option<&str>)> = live
        .iter()
        .filter_map(|p| p.remote.as_ref().map(|r| (r, p.env.as_deref())))
        .collect();
    let locals = live.len() - remotes.len();

    if remotes.is_empty() {
        return Sheet {
            title: title_of(verb, scope),
            body: trn!(
                safety,
                n = live.len(),
                one = "{n} live session will be disconnected. Anything still running there stops.",
                other =
                    "{n} live sessions will be disconnected. Anything still running there stops."
            ),
            hosts: Vec::new(),
            more: 0,
            tail: String::new(),
            prod,
            admin: 0,
            original: None,
        };
    }

    // Distinct targets in pane order; two panes on one host are one line ("2 panes").
    let mut hosts: Vec<HostLine> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    for (r, env) in &remotes {
        if !names.contains(&r.name.as_str()) {
            names.push(&r.name);
        }
        match hosts
            .iter_mut()
            .find(|h| h.address == r.address && h.jump == r.jump && h.env.as_deref() == *env)
        {
            Some(h) => h.panes += 1,
            None => hosts.push(HostLine {
                env: env.map(str::to_string),
                address: r.address.clone(),
                jump: r.jump.clone(),
                panes: 1,
            }),
        }
    }
    // The plate word (PROD, STG, a label's own name): never translated.
    let env =
        most_severe_env(remotes.iter().map(|(_, e)| e.map(str::to_string))).map(|e| env_label(&e));
    let env = env.as_deref();
    let title = match scope {
        Scope::Pane | Scope::Tab(_) => match names.len() {
            1 => title_named(verb, names[0], env),
            n => title_hosts(verb, names[0], n - 1, env),
        },
        Scope::Tabs(n) => title_tabs(*n, env),
        Scope::Quit => title_app(env),
    };
    let body = trn!(
        safety,
        n = remotes.len(),
        one = "{n} live remote session will be disconnected:",
        other = "{n} live remote sessions will be disconnected:"
    );
    // Bounded, but a PROD host is never folded into "and N more" (TAB_MENU_R1 M2: close confirms with host name):
    // when the list is cut, every PROD line is kept, first, and the other lines fill what is left.
    let more = if hosts.len() > MAX_HOST_LINES {
        let (mut keep, rest): (Vec<HostLine>, Vec<HostLine>) =
            hosts.into_iter().partition(|h| is_prod(h.env.as_deref()));
        let room = MAX_HOST_LINES.saturating_sub(keep.len());
        let more = rest.len().saturating_sub(room);
        keep.extend(rest.into_iter().take(room));
        hosts = keep;
        more
    } else {
        0
    };
    let tail = if locals > 0 {
        trn!(
            safety,
            n = locals,
            one = "{n} local shell also closes. Anything still running stops.",
            other = "{n} local shells also close. Anything still running stops."
        )
    } else {
        tr!(safety, "Anything still running there stops.").to_owned()
    };
    Sheet {
        title,
        body,
        hosts,
        more,
        tail,
        prod,
        admin: 0,
        original: None,
    }
}

// ---------- The rest of the sheet's words (drawn by the workspace) ----------

/// "and 3 more", under a cut host list.
pub(crate) fn more_label(n: usize) -> String {
    trn!(safety, n = n, one = "and {n} more", other = "and {n} more")
}

/// "2 panes", beside a host line.
pub(crate) fn panes_label(n: usize) -> String {
    trn!(safety, n = n, one = "{n} pane", other = "{n} panes")
}

/// The keyboard line: keys are the bound keys' names, never part of the translation (review M7 rule 6).
pub(crate) fn keys_hint(prod: bool) -> String {
    if prod {
        tr!(
            safety,
            "{plate} \u{b7} {tab} to Close, then {enter} \u{b7} {esc} cancels",
            plate = "PROD",
            tab = "tab",
            enter = "\u{21a9}",
            esc = "esc"
        )
    } else {
        tr!(
            safety,
            "{tab} to Close, then {enter} \u{b7} {esc} cancels",
            tab = "tab",
            enter = "\u{21a9}",
            esc = "esc"
        )
    }
}

/// The Cancel button.
pub(crate) fn cancel_button() -> &'static str {
    tr!(button, "Cancel")
}

/// Issue #342: the middle button when closing a detached window with live sessions: they stay, in the main window.
pub(crate) fn move_to_main_button() -> &'static str {
    tr!(button, "Move tabs to main window")
}

/// The confirm button: Disconnect, Quit (nothing remote), or Close and disconnect.
pub(crate) fn confirm_button(disconnect: bool, quit_nothing_remote: bool) -> &'static str {
    if disconnect {
        tr!(button, "Disconnect")
    } else if quit_nothing_remote {
        tr!(button, "Quit")
    } else {
        tr!(button, "Close and disconnect")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(name: &str, address: &str, jump: Option<&str>, env: Option<&str>) -> LivePane {
        LivePane {
            remote: Some(Remote {
                name: name.into(),
                address: address.into(),
                jump: jump.map(str::to_string),
            }),
            env: env.map(str::to_string),
            admin: false,
        }
    }

    fn local() -> LivePane {
        LivePane {
            remote: None,
            env: None,
            admin: false,
        }
    }

    /// Nobody else names the parts an upload left on a server: the question before the tab goes does, and how many more.
    #[test]
    fn files_with_parts_on_a_server_are_named_before_the_tab_closes() {
        let base = || {
            sheet(
                &Scope::Tab("nas".into()),
                &[ssh("nas", "key@nas:9000", None, None)],
            )
        };
        assert_eq!(with_leftovers(base(), Vec::new(), 0).tail, base().tail);
        let one = with_leftovers(base(), vec!["a.iso".into()], 1).tail;
        assert!(
            one.contains("unfinished upload stay on the server"),
            "{one}"
        );
        let many = with_leftovers(base(), vec!["a.iso".into(), "b.iso".into()], 7).tail;
        assert!(
            many.contains("a.iso, b.iso") && many.contains("5 more"),
            "{many}"
        );
    }

    /// Issue #360 T8/T10: a closing ADMIN shell is named on the sheet (tag and words); it never makes the sheet a
    /// PROD sheet.
    #[test]
    fn an_admin_shell_is_named_on_the_close_sheet() {
        let admin = LivePane {
            admin: true,
            ..local()
        };
        let s = sheet(&Scope::Tab("cmd".into()), std::slice::from_ref(&admin));
        assert_eq!(s.admin, 1);
        assert!(!s.prod);
        assert!(
            s.body
                .contains("1 of them is a shell running with administrator rights (ADMIN)."),
            "{}",
            s.body
        );
        let s = sheet(
            &Scope::Quit,
            &[
                admin.clone(),
                admin,
                local(),
                ssh("db", "pg@db", None, None),
            ],
        );
        assert_eq!(s.admin, 2);
        assert!(
            s.tail.contains("2 of them are shells running"),
            "{}",
            s.tail
        );
        let s = sheet(&Scope::Pane, &[local()]);
        assert_eq!(s.admin, 0);
        assert!(!s.body.contains("administrator"));
    }

    #[test]
    fn one_prod_pane_names_host_environment_and_address() {
        let s = sheet(
            &Scope::Pane,
            &[ssh("fw-edge-01", "admin@192.0.2.1", None, Some("prod"))],
        );
        assert_eq!(s.title, "Close \u{201c}fw-edge-01\u{201d} (PROD)?");
        assert_eq!(s.body, "1 live remote session will be disconnected:");
        assert_eq!(s.hosts.len(), 1);
        assert_eq!(s.hosts[0].text(), "admin@192.0.2.1");
        assert_eq!(s.hosts[0].env.as_deref(), Some("prod"));
        assert!(s.prod);
        assert_eq!(s.more, 0);
    }

    #[test]
    fn hop_chain_is_listed() {
        let s = sheet(
            &Scope::Tab("core".into()),
            &[ssh(
                "core-sw",
                "netops@10.0.0.2",
                Some("bastion,dmz-jump"),
                Some("staging"),
            )],
        );
        assert_eq!(s.title, "Close \u{201c}core-sw\u{201d} (STG)?");
        assert_eq!(s.hosts[0].text(), "netops@10.0.0.2 via bastion,dmz-jump");
        assert!(!s.prod);
    }

    #[test]
    fn mixed_split_names_every_host_and_the_most_severe_environment() {
        let s = sheet(
            &Scope::Tab("fw-edge-01".into()),
            &[
                ssh("lab-1", "root@lab-1", None, Some("lab")),
                ssh("fw-edge-01", "admin@192.0.2.1", None, Some("prod")),
                local(),
            ],
        );
        assert_eq!(
            s.title,
            "Close \u{201c}lab-1\u{201d} and 1 other host (PROD)?"
        );
        assert_eq!(s.body, "2 live remote sessions will be disconnected:");
        let lines: Vec<String> = s.hosts.iter().map(HostLine::text).collect();
        assert_eq!(lines, ["root@lab-1", "admin@192.0.2.1"]);
        // Each line keeps its own pane's environment, never the tab's.
        assert_eq!(s.hosts[0].env.as_deref(), Some("lab"));
        assert_eq!(s.hosts[1].env.as_deref(), Some("prod"));
        assert_eq!(
            s.tail,
            "1 local shell also closes. Anything still running stops."
        );
        assert!(s.prod);
    }

    #[test]
    fn two_panes_on_one_host_are_one_line_with_a_count() {
        let s = sheet(
            &Scope::Tab("db".into()),
            &[
                ssh("db", "pg@db1", None, Some("prod")),
                ssh("db", "pg@db1", None, Some("prod")),
            ],
        );
        assert_eq!(s.title, "Close \u{201c}db\u{201d} (PROD)?");
        assert_eq!(s.body, "2 live remote sessions will be disconnected:");
        assert_eq!(s.hosts.len(), 1);
        assert_eq!(s.hosts[0].text(), "pg@db1 (2 panes)");
    }

    #[test]
    fn unclassified_hosts_have_no_environment_suffix() {
        let s = sheet(&Scope::Pane, &[ssh("box", "me@box", None, None)]);
        assert_eq!(s.title, "Close \u{201c}box\u{201d}?");
        assert!(!s.prod);
    }

    /// UI_BATCH_0.1.6_R1 S1: closing a tab says that its transfer stops, as Disconnect and Quit do.
    #[test]
    fn a_close_names_the_transfers_it_stops() {
        let live = [ssh("db", "pg@db", None, None)];
        let plain = sheet_with_runs(&Scope::Tab("db".into()), &live, 0);
        assert_eq!(also(plain.clone(), &Sharing::default()), plain);
        let work = Sharing {
            transfers: 1,
            ..Sharing::default()
        };
        let s = also(plain, &work);
        assert!(
            s.tail.contains("1 transfer in progress (cancelled"),
            "{}",
            s.tail
        );
    }

    /// BUG-064: quitting with only tunnels or transfers running asks too, and names them; with sessions as well, the
    /// usual sheet gets an "Also stops" line.
    /// MCP-001 step 3e (review S10): open AI agent requests make Quit ask; waiting ones are withdrawn, running ones
    /// are disconnected and may go on on the host. With sessions too, they are in the "Also stops" line.
    #[test]
    fn quit_names_open_agent_requests() {
        let work = Sharing {
            agents_waiting: 2,
            agents_running: 1,
            ..Sharing::default()
        };
        assert!(!work.is_empty());
        let s = quit_sheet(&[], 0, &work);
        assert_eq!(
            s.body,
            "Quitting stops 2 AI agent requests waiting for you (withdrawn) and 1 AI agent command running \
             (disconnected; it may keep running on the host)."
        );
        let live = [ssh("db", "pg@db", None, None)];
        let s = quit_sheet(&live, 0, &work);
        assert!(
            s.tail.contains("2 AI agent requests waiting for you"),
            "{}",
            s.tail
        );
    }

    #[test]
    fn quit_names_running_tunnels_and_transfers() {
        let work = Sharing {
            tunnels: 2,
            transfers: 1,
            ..Sharing::default()
        };
        assert!(!work.is_empty());
        assert!(
            !Sharing {
                tunnels: 1,
                ..Sharing::default()
            }
            .is_empty()
        );
        let s = quit_sheet(&[], 0, &work);
        assert_eq!(s.title, "Quit MyXterm?");
        assert_eq!(
            s.body,
            "Quitting stops 1 transfer in progress (cancelled, partial files removed) and 2 running tunnels \
             (connections through them drop)."
        );
        assert!(!s.prod);
        let live = [ssh("db", "pg@db", None, Some("prod"))];
        let s = quit_sheet(&live, 0, &work);
        assert!(s.prod);
        assert!(s.title.starts_with("Close MyXterm"), "{}", s.title);
        assert!(
            s.tail.ends_with(
                "Also stops: 1 transfer in progress (cancelled, partial files removed) and 2 running tunnels \
                 (connections through them drop)."
            ),
            "{}",
            s.tail
        );
        // Nothing else running: exactly the old sheet.
        assert_eq!(
            quit_sheet(&live, 0, &Sharing::default()),
            sheet_with_runs(&Scope::Quit, &live, 0)
        );
    }

    #[test]
    fn many_tabs_and_quit_are_bounded() {
        let live: Vec<LivePane> = (0..10)
            .map(|i| ssh(&format!("h{i}"), &format!("u@h{i}"), None, None))
            .collect();
        let s = sheet(&Scope::Tabs(10), &live);
        assert_eq!(s.title, "Close 10 tabs?");
        assert_eq!(s.hosts.len(), MAX_HOST_LINES);
        assert_eq!(s.more, 10 - MAX_HOST_LINES);
        let mut live = live;
        live.push(ssh("p", "u@p", None, Some("production")));
        let s = sheet(&Scope::Quit, &live);
        assert_eq!(s.title, "Close MyXterm (PROD)?");
        assert!(s.prod);
        assert_eq!(s.body, "11 live remote sessions will be disconnected:");
    }

    #[test]
    fn disconnect_asks_only_when_something_shares_the_connection_or_prod() {
        let plain = [ssh("web", "u@web", None, None)];
        let prod = [ssh("db", "pg@db", None, Some("prod"))];
        let none = Sharing::default();
        assert!(!disconnect_asks(&plain, &none), "nothing shared: at once");
        assert!(
            disconnect_asks(&prod, &none),
            "PROD always names the host first"
        );
        let files = Sharing {
            files: 1,
            ..Sharing::default()
        };
        assert!(disconnect_asks(&plain, &files));
        let busy = Sharing {
            transfers: 2,
            ..Sharing::default()
        };
        assert!(disconnect_asks(&plain, &busy));
        let ops = Sharing {
            operations: 1,
            ..Sharing::default()
        };
        assert!(disconnect_asks(&plain, &ops), "a delete in flight is named");
        // A split tab with two live sessions always asks (R2 M2).
        let two = [ssh("a", "u@a", None, None), ssh("b", "u@b", None, None)];
        assert!(disconnect_asks(&two, &none));
    }

    /// The work of the Files is named beside what is live, and PROD shows on the sheet.
    #[test]
    fn running_transfers_are_named_in_every_question() {
        let work = Sharing {
            transfers: 1,
            prod: vec!["ops@web1".into(), "ops@web1".into(), "ops@web2".into()],
            ..Sharing::default()
        };
        let named = "On PROD: ops@web1 and ops@web2.";
        let live = [ssh("db", "pg@db", None, None)];
        let alone = sheet_with_work(&Scope::Tab("db".into()), &[], 0, &work);
        assert!(alone.body.contains("1 transfer in progress"), "{alone:?}");
        for s in [
            sheet_with_work(&Scope::Tabs(2), &live, 0, &work),
            quit_sheet(&live, 0, &work),
        ] {
            assert!(s.tail.contains("1 transfer in progress"), "{s:?}");
            assert!(s.prod && s.tail.ends_with(named), "{s:?}");
        }
        assert!(alone.prod && alone.tail == named);
        let none = Sharing::default();
        let s = sheet_with_work(&Scope::Tabs(2), &live, 0, &none);
        assert!(!s.prod && !s.tail.contains("transfer"));
        assert!(!quit_sheet(&[], 0, &none).body.contains("stops"));
    }

    /// SRV-106: messages that are only in the page are no less than a transfer.
    #[test]
    fn received_messages_that_nobody_saved_ask() {
        let work = Sharing {
            messages: 3,
            ..Sharing::default()
        };
        assert!(work.cuts_off() && !work.is_empty());
        assert_eq!(work.phrase(), "3 received syslog messages (not saved)");
    }

    #[test]
    fn disconnect_sheet_names_hosts_and_exactly_what_stops() {
        let sharing = Sharing {
            files: 1,
            commanders: vec!["Commander \u{b7} pg@db".into()],
            transfers: 2,
            operations: 0,
            messages: 0,
            tunnels: 0,
            agents_waiting: 0,
            agents_running: 0,
            prod: Vec::new(),
        };
        let s = disconnect_sheet("db", &[ssh("db", "pg@db", None, Some("prod"))], &sharing);
        assert_eq!(s.title, "Disconnect \u{201c}db\u{201d} (PROD)?");
        assert_eq!(
            s.body,
            "1 remote session will end, with anything still running in it. The tab stays open with its output \
             and Reconnect:"
        );
        assert_eq!(s.hosts[0].text(), "pg@db");
        assert_eq!(
            s.tail,
            "Also stops: the Files panel, the Commander tab \u{201c}Commander \u{b7} pg@db\u{201d} and 2 transfers \
             in progress (cancelled, partial files removed)."
        );
        assert!(s.prod);
        let s = disconnect_sheet(
            "web",
            &[ssh("web", "u@web", None, None)],
            &Sharing {
                transfers: 1,
                ..Sharing::default()
            },
        );
        assert_eq!(s.title, "Disconnect \u{201c}web\u{201d}?");
        assert!(s.tail.starts_with("Also stops: 1 transfer in progress"));
        let s = disconnect_sheet(
            "web",
            &[ssh("web", "u@web", None, None)],
            &Sharing {
                operations: 2,
                ..Sharing::default()
            },
        );
        assert_eq!(
            s.tail,
            "Also stops: 2 file operations in progress (stops part-way)."
        );
        assert_eq!(
            disconnect_sheet("web", &[], &Sharing::default()).body,
            "The session has already ended."
        );
    }

    #[test]
    fn a_prod_host_is_never_folded_into_more() {
        // Seven plain hosts first, then two PROD ones at positions 8 and 9.
        let mut live: Vec<LivePane> = (0..7)
            .map(|i| ssh(&format!("h{i}"), &format!("u@h{i}"), None, None))
            .collect();
        live.push(ssh("db", "pg@db-prod", None, Some("prod")));
        live.push(ssh("fw", "admin@fw-prod", None, Some("prod")));
        let s = sheet(&Scope::Tabs(9), &live);
        let lines: Vec<String> = s.hosts.iter().map(HostLine::text).collect();
        assert_eq!(lines.len(), MAX_HOST_LINES);
        assert_eq!(&lines[..2], ["pg@db-prod", "admin@fw-prod"]);
        assert_eq!(s.more, 9 - MAX_HOST_LINES);
        // More PROD hosts than lines: all of them are listed, nothing PROD is counted in "more".
        let live: Vec<LivePane> = (0..8)
            .map(|i| ssh(&format!("p{i}"), &format!("u@p{i}"), None, Some("prod")))
            .chain([ssh("x", "u@x", None, None)])
            .collect();
        let s = sheet(&Scope::Quit, &live);
        assert_eq!(s.hosts.len(), 8);
        assert!(s.hosts.iter().all(|h| is_prod(h.env.as_deref())));
        assert_eq!(s.more, 1);
    }

    #[test]
    fn a_running_run_on_hosts_is_named() {
        let s = sheet_with_runs(&Scope::Tabs(2), &[], 1);
        assert_eq!(s.title, "Close 2 tabs?");
        assert_eq!(s.body, "1 run on hosts in progress is cancelled.");
        let s = sheet_with_runs(&Scope::Tabs(3), &[ssh("a", "u@a", None, None)], 2);
        assert!(
            s.tail
                .ends_with("2 runs on hosts in progress are cancelled."),
            "{}",
            s.tail
        );
        let s = sheet_with_runs(&Scope::Tabs(3), &[local()], 1);
        assert!(
            s.body.ends_with("1 run on hosts in progress is cancelled."),
            "{}",
            s.body
        );
        assert_eq!(
            sheet_with_runs(&Scope::Pane, &[local()], 0),
            sheet(&Scope::Pane, &[local()])
        );
    }

    #[test]
    fn local_only_closes_keep_the_original_wording() {
        let s = sheet(&Scope::Pane, &[local()]);
        assert_eq!(s.title, "Close this pane?");
        assert_eq!(
            s.body,
            "1 live session will be disconnected. Anything still running there stops."
        );
        assert!(s.hosts.is_empty() && s.tail.is_empty());
        let s = sheet(&Scope::Tab("zsh".into()), &[local(), local()]);
        assert_eq!(s.title, "Close \u{201c}zsh\u{201d}?");
        assert!(s.body.starts_with("2 live sessions will be disconnected."));
        assert_eq!(sheet(&Scope::Tabs(3), &[local()]).title, "Close 3 tabs?");
        assert_eq!(sheet(&Scope::Quit, &[local()]).title, "Close MyXterm?");
    }
}
