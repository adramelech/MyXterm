//! "Processes of this host…" (MON-003): all processes of a host, asked over a connection that is there already: that of
//! the tab in front, or the one the board of hosts has. One can be ended or given another priority. What is sent and
//! how the answer is read is `myxterm_monitor::procs`.
//!
//! Asked when the list opens, on Refresh and after a change, never by a timer. A process is its number and its start:
//! both are compared on the host right before something is done, so another process that got the number is safe.

use super::containers_view::say;
use super::list_sheet::{Cell, Head, Line, ListSheet, Press, Question, Source, marked};
use super::sidebar_monitor::{bytes, percent};
use super::*;
use crate::text_input::TextInput;
use myxterm_files::Channels;
use myxterm_monitor::procs::{self, Act, Column, NICE, Ours, Outcome, Row, Trouble, Word};
use std::sync::Arc;
use std::time::Duration;

const ANSWER: Duration = Duration::from_secs(20);

/// The host whose things a sheet lists, and the connection it is asked over.
#[derive(Clone)]
pub(super) struct Whose {
    /// "ops@web-1 via bastion", as the connection was signed in to.
    pub host: String,
    pub env: Option<String>,
    /// The saved session it came from: when that becomes production, so does this.
    pub session: Option<String>,
    /// The terminal it was opened from: its PROD state counts, as it is when it is asked for.
    pub view: Option<Entity<TerminalView>>,
    pub link: Arc<dyn Channels>,
}

impl Whose {
    pub fn prod(&self, cx: &App) -> bool {
        let now = self.session.as_deref().and_then(crate::place::environment);
        let is = |env: Option<&str>| env.is_some_and(myxterm_sessions::is_prod_env);
        (self.view.as_ref()).is_some_and(|v| v.read(cx).link().prod())
            || is(self.env.as_deref())
            || is(now.as_deref())
    }

    /// The environment as the plate says it.
    pub fn plate(&self, cx: &App) -> Option<String> {
        match self.prod(cx) {
            true => Some("prod".into()), // l10n: not-ui an environment's id
            false => self.env.clone(),
        }
    }

    /// The answer to one command, as text.
    pub async fn ask(
        self,
        command: String,
        most: usize,
        within: Duration,
        exec: gpui::BackgroundExecutor,
    ) -> Result<String, String> {
        let out = say(self.link, command, most, within, exec).await?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

/// "ops@web-1 via bastion".
pub(super) fn host_words(target: &SshTarget) -> String {
    match &target.jump {
        Some(j) => tr!("{target} via {jump}", target = target.label(), jump = j),
        None => target.label(),
    }
}

pub(super) struct Processes {
    whose: Whose,
    list: Vec<Row>,
    /// The account that the host says asks: it is what can end a process, whatever the head says.
    account: String,
    by: Column,
    more: bool,
    trouble: Option<String>,
    asking: bool,
    form: Option<Form>,
}

/// Another priority for a process.
struct Form {
    row: Row,
    value: Entity<TextInput>,
    at: Place,
    trouble: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Value,
    Cancel,
    Go,
}

const PLACES: [Place; 3] = [Place::Value, Place::Cancel, Place::Go];

type View = ListSheet<Processes>;

/// A process as a question and its result name it.
fn called(r: &Row) -> String {
    tr!("{name}, process {pid}", name = r.name, pid = r.id.pid)
}

/// What is typed on production: the name and the number, since a process calls itself what it likes. Only the number
/// when the name can't be typed.
fn typed_name(r: &Row) -> String {
    let plain = |c: char| c.is_ascii_graphic() || c == ' ';
    match !r.name.is_empty() && r.name.trim() == r.name && r.name.chars().all(plain) {
        true => format!("{} {}", r.name, r.id.pid),
        false => r.id.pid.to_string(),
    }
}

fn unreadable() -> String {
    tr!("The host's answer can't be read.").into()
}

fn word() -> Result<Word, String> {
    Word::new().map_err(|e| e.to_string())
}

/// Does `act` to `r`, or only looks at it.
async fn ask_act(
    whose: Whose,
    r: Row,
    act: Act,
    exec: gpui::BackgroundExecutor,
) -> Result<Outcome, String> {
    let word = word()?;
    let command = procs::act(&word, r.id, act).ok_or_else(unreadable)?;
    let said = whose.ask(command, procs::ACT_BYTES, ANSWER, exec).await?;
    procs::outcome(&word, &said).ok_or_else(unreadable)
}

fn gone() -> String {
    tr!("This process has ended already. Nothing was done.").into()
}

/// What to say of it; true: it isn't what was wanted.
fn result(r: &Row, host: &str, act: Act, said: Result<Outcome, String>) -> (bool, String) {
    let name = called(r);
    match said {
        Err(e) => {
            // It may have been done all the same.
            let what = tr!(
                "{name}: it isn't known whether this was done. {why}",
                name = name,
                why = e
            );
            (true, what)
        }
        Ok(Outcome::Ended) => (
            false,
            tr!("{name} on {host} has ended.", name = name, host = host),
        ),
        Ok(Outcome::Gone) => (true, format!("{name}: {}", gone())),
        Ok(Outcome::Still | Outcome::Here(_)) => (
            true,
            tr!(
                "{name} was asked to end and still runs. It may need a moment, or it ignores this.",
                name = name
            ),
        ),
        Ok(Outcome::Niced(n)) => (
            false,
            tr!(
                "{name} on {host} has the priority {number} now.",
                name = name,
                host = host,
                number = n
            ),
        ),
        Ok(Outcome::Refused(said)) if matches!(act, Act::Nice(_)) => (
            true,
            tr!(
                "{name}: the host refused. Only root may raise a priority or change that of another account's process. {said}",
                name = name,
                said = said
            ),
        ),
        Ok(Outcome::Refused(said)) => (
            true,
            tr!(
                "{name}: the host refused. Another account's process can be ended by root only. {said}",
                name = name,
                said = said
            ),
        ),
    }
}

/// The state's letter in words.
fn state(c: char) -> &'static str {
    match c {
        'R' => tr!(ctx = "state of a process", "runs"),
        'D' => tr!(ctx = "state of a process", "waits for a disk"),
        'T' | 't' => tr!(ctx = "state of a process", "stopped"),
        'Z' => tr!(ctx = "state of a process", "ended, not cleared away"),
        _ => tr!(ctx = "state of a process", "waits"),
    }
}

impl Processes {
    fn take(&mut self, l: procs::List) {
        (self.list, self.more, self.account) = (l.rows, l.more, l.account);
        procs::sort(&mut self.list, self.by);
    }

    fn row(&self, i: Option<usize>) -> Option<&Row> {
        self.list.get(i?).filter(|r| r.can_act())
    }
}

fn close_form(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    v.s.form = None;
    window.focus(&v.focus_handle(cx), cx);
    cx.notify();
}

fn submit(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    let Some(f) = v.s.form.as_mut() else {
        return;
    };
    let value = f.value.read(cx).text().trim().parse::<i8>().ok();
    let Some(value) = value.filter(|n| NICE.contains(n)) else {
        (f.trouble, f.at) = (true, Place::Value);
        let h = f.value.focus_handle(cx);
        window.focus(&h, cx);
        cx.notify();
        return;
    };
    let row = f.row.clone();
    close_form(v, window, cx);
    if v.s.whose.prod(cx) {
        ask_first(v, row, Act::Nice(value), window, cx);
    } else {
        Processes::go(v, (row, Act::Nice(value)), cx);
    }
}

/// The question before something is done to a process.
fn ask_first(v: &mut View, r: Row, act: Act, window: &mut Window, cx: &mut Context<View>) {
    let host = v.s.whose(cx).1;
    let (title, what, go) = match act {
        Act::Kill => (
            tr!("Force {name} to end?", name = called(&r)),
            tr!("It ends at once and can't save or clean up anything."),
            tr!(button, "Force to end"),
        ),
        Act::Nice(_) => (
            tr!("Change the priority of {name}?", name = called(&r)),
            tr!("It gets more or less of the CPUs when others want them too."),
            tr!(button, ctx = "priority of a process", "Change"),
        ),
        Act::End | Act::Look => (
            tr!("End {name}?", name = called(&r)),
            tr!("It is asked to end, and may save its work first."),
            tr!(button, "End process"),
        ),
    };
    let mut text = vec![tr!("On {host}, account {user}", host = host, user = r.user)];
    if !r.command.is_empty() {
        text.push(r.command.clone());
    }
    if let Act::Nice(n) = act {
        text.push(tr!("Priority: {from} \u{2192} {to}", from = r.nice, to = n));
    }
    text.push(what.into());
    if !matches!(act, Act::Nice(_)) {
        match r.ours {
            Ours::Not => {}
            Ours::Connection => text.push(
                tr!("MyXterm's own connection to this host runs through it and ends with it.")
                    .into(),
            ),
            Ours::Service => text.push(
                tr!(
                    safety,
                    "This is the service that takes the connections to this host. Without it nobody can sign in any more, and you can't either, until somebody starts it again at the machine itself."
                )
                .into(),
            ),
        }
    }
    let q = Question {
        title,
        text,
        go: go.into(),
        name: typed_name(&r),
        act: (r.clone(), act),
    };
    let name = r.name.clone();
    let look = ask_act(
        v.s.whose.clone(),
        r,
        Act::Look,
        cx.background_executor().clone(),
    );
    let look = async move {
        match look.await? {
            Outcome::Here(now) if now == name => Ok(()),
            Outcome::Here(now) => Err(tr!(
                "This process is another program now: {name}. Nothing was done; refresh the list.",
                name = now
            )),
            Outcome::Gone => Err(gone()),
            _ => Err(unreadable()),
        }
    };
    v.question(q, look, window, cx);
}

impl Source for Processes {
    type Act = (Row, Act);
    const ID: &'static str = "processes"; // l10n: not-ui id

    fn title(&self) -> &'static str {
        tr!("Processes of this host")
    }

    fn refresh(v: &mut View, cx: &mut Context<View>) {
        if v.s.asking {
            return;
        }
        (v.s.asking, v.s.trouble) = (true, None);
        let (whose, exec) = (v.s.whose.clone(), cx.background_executor().clone());
        let asked = async move {
            let word = word()?;
            let command = procs::list(&word);
            let said = whose.ask(command, procs::LIST_BYTES, ANSWER, exec).await?;
            procs::parse(&word, &said).map_err(|t| match t {
                Trouble::NotAShell => {
                    tr!("This host doesn't run commands beside the terminal.").into()
                }
                Trouble::NotLinux(_) => {
                    tr!("Processes can be listed on Linux hosts only.").to_owned()
                }
            })
        };
        v.ask(
            asked,
            |v, r, _| {
                v.s.asking = false;
                match r {
                    Ok(l) => v.s.take(l),
                    // Old rows never look like new ones.
                    Err(e) => (v.s.list, v.s.trouble) = (Vec::new(), Some(e)),
                }
            },
            cx,
        );
    }

    fn lines(&self, _: &str) -> Vec<Line> {
        (self.list.iter())
            .map(|r| {
                let cpu = (r.cpu).map_or_else(|| "\u{2013}".to_owned(), |c| percent(c.into()));
                let what = match r.command.is_empty() {
                    true => format!("[{}]", r.name), // l10n: not-ui as ps writes it
                    false => r.command.clone(),
                };
                let col = match r.state {
                    'R' => color::OK,
                    'D' | 'Z' => color::WARN,
                    _ => color::TEXT_TERTIARY,
                };
                let nice = tr!("Priority: {number}", number = r.nice);
                let parent = tr!("Started by process {pid}", pid = r.parent);
                Line {
                    key: format!("{} {}", r.id.pid, r.id.started), // l10n: not-ui a key
                    dot: Some((col, r.state == 'R')),
                    env: None,
                    cells: vec![
                        Cell::name(0.24, r.name.clone()),
                        Cell::new(0.1, r.id.pid.to_string()),
                        Cell::new(0.13, r.user.clone()),
                        Cell::new(0.09, cpu),
                        Cell::new(0.12, bytes(r.memory)),
                        Cell::new(0.32, what.clone()),
                    ],
                    whole: [&called(r), &r.user, state(r.state), &nice, &parent, &what].join("\n"),
                }
            })
            .collect()
    }

    fn heads(&self) -> Vec<Head> {
        let head = |part, label, sorts: Option<(&'static str, Column)>| Head {
            part,
            label,
            sorts: sorts.map(|s| s.0),
            on: sorts.is_some_and(|s| s.1 == self.by),
        };
        vec![
            head(
                0.24,
                tr!(ctx = "a process", "Name"),
                Some(("processes-by-name", Column::Name)),
            ),
            head(
                0.1,
                tr!(ctx = "a process", "PID"),
                Some(("processes-by-pid", Column::Pid)),
            ),
            head(
                0.13,
                tr!(ctx = "a process", "Account"),
                Some(("processes-by-user", Column::User)),
            ),
            head(
                0.09,
                tr!(ctx = "a process", "CPU"),
                Some(("processes-by-cpu", Column::Cpu)),
            ),
            head(
                0.12,
                tr!(ctx = "a process", "Memory"),
                Some(("processes-by-memory", Column::Memory)),
            ),
            head(0.32, tr!(ctx = "a process", "Command"), None),
        ]
    }

    fn whose(&self, cx: &App) -> (Option<String>, String) {
        let host = &self.whose.host;
        let text = match self.account.is_empty() {
            true => host.clone(),
            false => tr!(
                "{host}, signed in as {account}",
                host = host,
                account = self.account
            ),
        };
        (self.whose.plate(cx), text)
    }

    fn of_row(&self, i: usize) -> Vec<Press> {
        use ButtonKind::Secondary;
        if self.row(Some(i)).is_none() {
            return Vec::new();
        }
        vec![
            Press::new("processes-end", tr!("End process\u{2026}"), Secondary),
            Press::new("processes-kill", tr!("Force to end\u{2026}"), Secondary),
            Press::new("processes-nice", tr!("Priority\u{2026}"), Secondary),
        ]
    }

    fn of_all(&self) -> Vec<Press> {
        vec![Press::new(
            "processes-refresh",
            tr!(ctx = "containers of a host", "Refresh"),
            ButtonKind::Ghost,
        )]
    }

    fn press(
        v: &mut View,
        id: &'static str,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<View>,
    ) {
        let by = match id {
            "processes-refresh" => return Processes::refresh(v, cx),
            "processes-by-name" => Some(Column::Name),
            "processes-by-pid" => Some(Column::Pid),
            "processes-by-user" => Some(Column::User),
            "processes-by-cpu" => Some(Column::Cpu),
            "processes-by-memory" => Some(Column::Memory),
            _ => None,
        };
        if let Some(by) = by {
            v.s.by = by;
            procs::sort(&mut v.s.list, by);
            // `changed` finds the highlighted row again by the lines that are there still.
            return v.changed(cx);
        }
        let Some(r) = v.s.row(row).cloned() else {
            return;
        };
        match id {
            "processes-end" => ask_first(v, r, Act::End, window, cx),
            "processes-kill" => ask_first(v, r, Act::Kill, window, cx),
            "processes-nice" => {
                let label = tr!(
                    "Priority, {first} to {last}",
                    first = *NICE.start(),
                    last = *NICE.end()
                );
                let now = r.nice.to_string();
                let value = cx.new(|cx| TextInput::new(&label, &now, cx).max_len(4));
                window.focus(&value.focus_handle(cx), cx);
                v.said = None;
                v.s.form = Some(Form {
                    row: r,
                    value,
                    at: Place::Value,
                    trouble: false,
                });
            }
            _ => {}
        }
    }

    fn notes(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        if self.asking {
            v.push((false, tr!("Asking the host\u{2026}").into()));
        }
        if let Some(t) = &self.trouble {
            v.push((true, t.clone()));
        }
        if self.more {
            v.push((false, tr!("There are more than this list shows.").into()));
        }
        v
    }

    fn back(v: &mut View, window: &mut Window, cx: &mut Context<View>) -> bool {
        let open = v.s.form.is_some();
        if open {
            close_form(v, window, cx);
        }
        open
    }

    fn prod(&self, _: &Self::Act, cx: &App) -> bool {
        self.whose.prod(cx)
    }

    /// Without the service nobody gets back in: that is typed everywhere.
    fn typed(&self, act: &Self::Act, cx: &App) -> bool {
        let (r, what) = act;
        self.prod(act, cx) || r.ours == Ours::Service && !matches!(what, Act::Nice(_))
    }

    fn go(v: &mut View, (r, act): Self::Act, cx: &mut Context<View>) {
        let words = match act {
            Act::Nice(_) => tr!("Changing the priority of {name}\u{2026}", name = called(&r)),
            _ => tr!("Ending {name}\u{2026}", name = called(&r)),
        };
        let whose = v.s.whose.clone();
        let exec = cx.background_executor().clone();
        let work = async move {
            let host = whose.host.clone();
            let said = ask_act(whose, r.clone(), act, exec).await;
            result(&r, &host, act, said)
        };
        v.carry_out(words, work, cx);
    }

    fn paged(&self) -> bool {
        self.form.is_some()
    }

    fn page_focus(v: &View, cx: &App) -> Option<FocusHandle> {
        let f = v.s.form.as_ref()?;
        (f.at == Place::Value).then(|| f.value.focus_handle(cx))
    }

    fn page_key(
        v: &mut View,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<View>,
    ) -> bool {
        let Some(f) = v.s.form.as_mut() else {
            return false;
        };
        if f.value.focus_handle(cx).is_focused(window) {
            f.at = Place::Value;
        }
        match (key, f.at) {
            ("tab", at) => {
                let i = PLACES.iter().position(|p| *p == at).unwrap_or(0);
                f.at = PLACES[(i + if shift { 2 } else { 1 }) % 3];
                let h = v.focus_handle(cx);
                window.focus(&h, cx);
                cx.notify();
            }
            ("enter" | "space", Place::Cancel) => close_form(v, window, cx),
            ("enter", _) | ("space", Place::Go) => submit(v, window, cx),
            _ => return false,
        }
        true
    }

    fn page(v: &View, _: &mut Context<View>) -> Option<gpui::AnyElement> {
        let f = v.s.form.as_ref()?;
        let line = |text: String, col: u32| div().text_color(c(col)).child(text);
        Some(
            div()
                .debug_selector(|| "processes-form".into())
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    line(called(&f.row), color::TEXT).font_weight(FontWeight::SEMIBOLD),
                )
                .child(line(
                    tr!("On {host}, account {user}", host = v.s.whose.host, user = f.row.user),
                    color::TEXT_SECONDARY,
                ))
                .child(div().p(px(2.0)).child(f.value.clone()))
                .child(line(
                    tr!("The lower the number, the more of the CPUs it gets when others want them too. 0 is usual; only root may lower it.").into(),
                    if f.trouble { color::WARN } else { color::TEXT_SECONDARY },
                ))
                .into_any_element(),
        )
    }

    fn page_buttons(v: &View, cx: &mut Context<View>) -> Option<gpui::AnyElement> {
        let f = v.s.form.as_ref()?;
        Some(
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap_3()
                .child(
                    Workspace::button(
                        "processes-cancel",
                        "",
                        tr!(button, ctx = "session tree", "Cancel"),
                        false,
                    )
                    .when(f.at == Place::Cancel, marked)
                    .on_click(cx.listener(|v, _, window, cx| close_form(v, window, cx))),
                )
                .child(
                    Workspace::button(
                        "processes-go",
                        "",
                        tr!(button, ctx = "priority of a process", "Change"),
                        true,
                    )
                    .debug_selector(|| "processes-go".into())
                    .when(f.at == Place::Go, marked)
                    .on_click(cx.listener(
                        |v, ev: &gpui::ClickEvent, window, cx| {
                            // The keyboard answers through `page_key`.
                            if !ev.is_keyboard() {
                                submit(v, window, cx);
                            }
                        },
                    )),
                )
                .into_any_element(),
        )
    }
}

impl Workspace {
    /// The host of the terminal in front, asked over its own connection; `None`: why not is in the banner.
    pub(super) fn front_host(
        &mut self,
        not_ssh: &'static str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Whose> {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_in(window)) else {
            self.banner = Some(not_ssh.to_owned());
            cx.notify();
            return None;
        };
        let pane = t.pane();
        let link = self.containers_link(pane);
        let why = tmux_view::unavailable(pane, link.as_deref(), not_ssh, cx);
        let view = pane.view.clone();
        let (Identity::Ssh(target), None, Some(link)) = (view.read(cx).identity(), why, link)
        else {
            self.banner = why.map(str::to_owned);
            cx.notify();
            return None;
        };
        let mut target = target.clone();
        // The account that was signed in to, also when the session names none.
        let real = pane.link.as_ref().and_then(|l| l.signed_in_as());
        target.user = real.map(|(user, ..)| user).or(target.user);
        let host = host_words(&target);
        let env = self.pane_env(pane, cx);
        Some(Whose {
            host,
            env,
            session: pane.session.clone(),
            view: Some(view),
            link,
        })
    }

    pub(super) fn open_processes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let not_ssh = tr!("Processes can be listed in an SSH tab.");
        if let Some(whose) = self.front_host(not_ssh, window, cx) {
            self.open_processes_of(whose, window, cx);
        }
    }

    pub(super) fn open_processes_of(
        &mut self,
        whose: Whose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = Processes {
            whose,
            account: String::new(),
            list: Vec::new(),
            by: Column::default(),
            more: false,
            trouble: None,
            asking: false,
            form: None,
        };
        self.open_list(s, window, cx);
    }
}

#[cfg(test)]
#[path = "processes_view_tests.rs"]
pub(super) mod tests;
