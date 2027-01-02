//! "tmux sessions…" (SSH-108): the tmux sessions of the host in front, over the tab's own connection; a pick opens one
//! in a new tab. What is asked and typed, and what a hostile name may do, is `crates/tmux`'s; this is the list on
//! screen. "GNU Screen sessions…" (TERM-149) is the same list for GNU Screen, without the rows for tabs.
//!
//! The host is asked once per opening, only when the user asks for it, and only if its SSH server is one a Linux, BSD or
//! macOS host runs (as host monitoring does): a switch never gets a command it might take for something else.

use super::*;
use crate::list_picker::{ListPicker, PickItem, PickerEvent};
use futures::future::{Either, select};
use myxterm_files::Channels;
use myxterm_tmux::{Answer, Session, Target, screen};
use std::time::Duration;

/// The host has this long to answer.
const ANSWER: Duration = Duration::from_secs(10);
const NEW: &str = "new";
/// Before the id of the row that opens the same session as tabs (TERM-113).
const TABS: &str = "tabs ";

/// Whose sessions are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Tmux,
    Screen,
}

/// The sessions the host named.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    Tmux(Vec<Session>),
    Screen(Vec<screen::Session>),
}

/// What the host said.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    /// Its sessions, and whether there are more.
    Sessions(Found, bool),
    NotInstalled,
    NotUnderstood,
}

impl Kind {
    fn command(self) -> &'static str {
        match self {
            Kind::Tmux => myxterm_tmux::LIST,
            Kind::Screen => screen::LIST,
        }
    }

    fn parse(self, out: &[u8]) -> Said {
        match self {
            Kind::Tmux => match myxterm_tmux::parse(out) {
                Answer::Sessions { list, more } => Said::Sessions(Found::Tmux(list), more),
                Answer::NoTmux => Said::NotInstalled,
                Answer::NotUnderstood => Said::NotUnderstood,
            },
            Kind::Screen => match screen::parse(out) {
                screen::Answer::Sessions { list, more } => {
                    Said::Sessions(Found::Screen(list), more)
                }
                screen::Answer::NoScreen => Said::NotInstalled,
                screen::Answer::NotUnderstood => Said::NotUnderstood,
            },
        }
    }

    fn title(self) -> &'static str {
        match self {
            Kind::Tmux => tr!(ctx = "list name", "tmux sessions"),
            Kind::Screen => tr!(ctx = "list name", "GNU Screen sessions"),
        }
    }

    fn not_ssh(self) -> &'static str {
        match self {
            Kind::Tmux => tr!("tmux sessions can be listed in an SSH tab."),
            Kind::Screen => tr!("GNU Screen sessions can be listed in an SSH tab."),
        }
    }

    fn none_running(self) -> &'static str {
        match self {
            Kind::Tmux => tr!("No tmux session is running on this host."),
            Kind::Screen => tr!("No GNU Screen session is running on this host."),
        }
    }

    fn not_installed(self) -> &'static str {
        match self {
            Kind::Tmux => tr!("tmux isn't installed on this host."),
            Kind::Screen => tr!("GNU Screen isn't installed on this host."),
        }
    }
}

impl Found {
    fn is_empty(&self) -> bool {
        match self {
            Found::Tmux(l) => l.is_empty(),
            Found::Screen(l) => l.is_empty(),
        }
    }

    fn rows(&self) -> Vec<PickItem> {
        match self {
            Found::Tmux(l) => rows(l),
            Found::Screen(l) => screen_rows(l),
        }
    }

    /// The command for the row `id`; with `tabs`, tmux's every window as a tab.
    fn command(&self, id: &str, tabs: bool) -> Option<String> {
        match self {
            Found::Tmux(l) => {
                let known = l.iter().find(|s| s.id.to_string() == id);
                match (known, tabs) {
                    _ if id == NEW && tabs => myxterm_tmux::create_control(&new_tmux(l)),
                    _ if id == NEW => myxterm_tmux::create(&new_tmux(l)),
                    (Some(s), true) => myxterm_tmux::control(s.target()),
                    (Some(s), false) => myxterm_tmux::attach(s.target()),
                    (None, _) => None,
                }
            }
            Found::Screen(l) if id == NEW => screen::open(&screen::Target::Named(new_screen(l))),
            Found::Screen(l) => {
                let s = l.iter().find(|s| s.pid.to_string() == id)?;
                screen::open(s.target())
            }
        }
    }
}

pub(super) struct TmuxPick {
    /// The window it is drawn in.
    pub(super) win: strips::WinId,
    pub(super) picker: Entity<ListPicker>,
    /// The pane it was opened from: its host is the one the new tab goes to, whatever is in front by then.
    view: Entity<TerminalView>,
    kind: Kind,
    found: Found,
    _sub: Subscription,
    _ask: gpui::Task<()>,
}

/// Why the host in front can't be asked over `link`: [`not_now`], or it may not run the commands of a Unix host.
pub(super) fn unavailable(
    pane: &Pane,
    link: Option<&dyn Channels>,
    not_ssh: &'static str,
    cx: &App,
) -> Option<&'static str> {
    not_now(pane, link, not_ssh, cx).or_else(|| {
        let software = link?.server_software();
        (!crate::monitor::may_ask(software.as_deref())).then_some(tr!(
            "Not supported: this host doesn't run OpenSSH or Dropbear. Nothing was sent."
        ))
    })
}

/// Why no host can be asked over `link` now. `not_ssh` says it for a tab of another kind.
pub(super) fn not_now(
    pane: &Pane,
    link: Option<&dyn Channels>,
    not_ssh: &'static str,
    cx: &App,
) -> Option<&'static str> {
    let v = pane.view.read(cx);
    if !matches!(v.identity(), Identity::Ssh(_)) {
        return Some(not_ssh);
    }
    let Some(link) = link else {
        return Some(tr!(
            "Needs MyXterm's own SSH engine; this tab uses the system's ssh (Edit session > Advanced SSH)."
        ));
    };
    if v.link().is_down() || v.exited() {
        return Some(tr!("The connection has ended."));
    }
    if !link.is_ready() {
        return Some(tr!("Waiting for the sign-in."));
    }
    None
}

/// What the host said, or why there is no answer.
async fn ask(
    kind: Kind,
    link: impl Channels,
    exec: gpui::BackgroundExecutor,
) -> Result<Said, String> {
    use tokio::io::AsyncReadExt as _;
    let answer = async {
        let io = link.open_exec(kind.command().to_owned()).await?;
        let mut out = Vec::new();
        // One byte more than is read tells the parser that there was more.
        io.take(myxterm_tmux::MAX_ANSWER as u64 + 1)
            .read_to_end(&mut out)
            .await
            .map_err(|e| e.to_string())?;
        Ok(kind.parse(&out))
    };
    futures::pin_mut!(answer);
    match select(answer, exec.timer(ANSWER)).await {
        Either::Left((r, _)) => r,
        Either::Right(_) => Err(tr!("The host didn't answer.").to_string()),
    }
}

fn new_tmux(taken: &[Session]) -> String {
    new_name(|n| taken.iter().any(|s| s.name == n))
}

fn new_screen(taken: &[screen::Session]) -> String {
    new_name(|n| taken.iter().any(|s| s.name == n))
}

/// A name for a new session that isn't taken: "main", "main-2", …
fn new_name(taken: impl Fn(&str) -> bool) -> String {
    let free = |n: &str| !taken(n);
    if free("main") {
        return "main".into();
    }
    (2..)
        .map(|i| format!("main-{i}"))
        .find(|n| free(n))
        .unwrap_or_default()
}

fn row(id: String, label: String, detail: Option<String>, icon: &'static str) -> PickItem {
    PickItem {
        id: id.into(),
        label: label.into(),
        detail: detail.map(Into::into),
        swatch: None,
        font: None,
        icon: Some(icon.into()),
        words: None,
    }
}

/// Sessions of Screen may share a name, so each shows its number too, as `screen -ls` writes it.
fn screen_rows(found: &[screen::Session]) -> Vec<PickItem> {
    let mut v: Vec<PickItem> = found
        .iter()
        .map(|s| {
            row(
                s.pid.to_string(),
                format!("{}.{}", s.pid, s.name),
                s.attached.then(|| tr!("open elsewhere").to_owned()),
                "terminal",
            )
        })
        .collect();
    v.push(row(
        NEW.into(),
        tr!(
            "New session \u{201C}{name}\u{201D}",
            name = new_screen(found)
        ),
        None,
        "plus",
    ));
    v
}

fn rows(found: &[Session]) -> Vec<PickItem> {
    let as_tabs = |id: &str, name: &str| {
        row(
            format!("{TABS}{id}"),
            tr!("{name}: every window a tab", name = name),
            None,
            "columns",
        )
    };
    let mut v: Vec<PickItem> = found
        .iter()
        .flat_map(|s| {
            let windows = trn!(
                n = s.windows as usize,
                one = "{n} window",
                other = "{n} windows"
            );
            let detail = if s.attached > 0 {
                tr!("{windows}, open elsewhere", windows = windows)
            } else {
                windows
            };
            let id = s.id.to_string();
            let tabs = as_tabs(&id, &s.name);
            [row(id, s.name.clone(), Some(detail), "terminal"), tabs]
        })
        .collect();
    v.push(row(
        NEW.into(),
        tr!("New session \u{201C}{name}\u{201D}", name = new_tmux(found)),
        None,
        "plus",
    ));
    v.push(row(
        format!("{TABS}{NEW}"),
        tr!(
            "New session \u{201C}{name}\u{201D}: every window a tab",
            name = new_tmux(found)
        ),
        None,
        "plus",
    ));
    v
}

impl Workspace {
    pub(super) fn open_tmux_picker(
        &mut self,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_in(window)) else {
            self.banner = Some(kind.not_ssh().to_owned());
            cx.notify();
            return;
        };
        let pane = t.pane();
        let why = unavailable(
            pane,
            pane.link.as_ref().map(|l| l as &dyn Channels),
            kind.not_ssh(),
            cx,
        );
        let (view, link) = match (why, pane.link.clone()) {
            (None, Some(link)) => (pane.view.clone(), link),
            (why, _) => {
                self.banner = why.map(str::to_owned);
                cx.notify();
                return;
            }
        };
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let picker = cx.new(|cx| {
            let mut p = ListPicker::new(kind.title(), Vec::new(), "".into(), true, cx);
            p.set_status(Some(tr!("Asking the host\u{2026}").into()), cx);
            p
        });
        let sub = self.hub_subscribe(&picker, cx, |ws, _, ev: &PickerEvent, window, cx| {
            let Some(p) = ws.close_tmux_picker(window, cx) else {
                return;
            };
            if let PickerEvent::Picked(id) = ev {
                ws.open_tmux(&p, id, window, cx);
            }
        });
        let exec = cx.background_executor().clone();
        let asked = cx.background_spawn(ask(kind, link, exec));
        let for_task = picker.clone();
        let task = cx.spawn(async move |ws, cx| {
            let answer = asked.await;
            let _ = ws.update(cx, |ws, cx| ws.tmux_answered(&for_task, answer, cx));
        });
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        self.tmux_pick = Some(TmuxPick {
            win,
            picker,
            view,
            kind,
            found: Found::Tmux(Vec::new()),
            _sub: sub,
            _ask: task,
        });
        cx.notify();
    }

    fn tmux_answered(
        &mut self,
        picker: &Entity<ListPicker>,
        answer: Result<Said, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.tmux_pick.as_mut().filter(|p| &p.picker == picker) else {
            return;
        };
        let (items, status) = match answer {
            Ok(Said::Sessions(found, more)) => {
                p.found = found;
                let note = if p.found.is_empty() {
                    Some(p.kind.none_running().to_string())
                } else if more {
                    Some(tr!("There are more sessions than this list shows.").to_string())
                } else {
                    None
                };
                (p.found.rows(), note)
            }
            Ok(Said::NotInstalled) => (Vec::new(), Some(p.kind.not_installed().to_string())),
            Ok(Said::NotUnderstood) => (
                Vec::new(),
                Some(tr!("This host doesn't run commands beside the terminal.").to_string()),
            ),
            Err(e) => (Vec::new(), Some(myxterm_monitor::proc::clean(&e))),
        };
        picker.update(cx, |p, cx| {
            p.set_items(items, cx);
            p.set_status(status.map(Into::into), cx);
        });
    }

    /// A new tab on the same connection that shows the picked session.
    fn open_tmux(&mut self, p: &TmuxPick, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (id, tabs) = match id.strip_prefix(TABS) {
            Some(id) => (id, true),
            None => (id, false),
        };
        let command = p.found.command(id, tabs);
        // The pane it was opened from, by identity: tabs may have moved or closed meanwhile.
        let from = self.tabs.iter().find_map(|t| match t {
            Tab::Terminal(t) => t.panes.iter().find(|q| q.view == p.view),
            _ => None,
        });
        let (Some(command), Some(pane)) = (command, from) else {
            return;
        };
        let Identity::Ssh(target) = pane.view.read(cx).identity().clone() else {
            return;
        };
        let (session, shared) = (
            pane.session.clone(),
            pane.link.as_ref().and_then(|l| l.shared()),
        );
        let mut target = target;
        target.container = None;
        target.options.remote_command = Some(command);
        // Shown already: its closed tabs come back, and no second connection.
        if tabs
            && let Ok(id) = id.parse()
            && self.tmux_show_again(&target, session.as_deref(), id, window, cx)
        {
            return;
        }
        self.open_ssh_with(target, session, shared, window, cx);
    }

    fn close_tmux_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TmuxPick> {
        let p = self.tmux_pick.take()?;
        let had = p.picker.read(cx).has_focus(window, cx);
        self.list_closed(had, Some(&p.view), window, cx);
        Some(p)
    }

    pub(super) fn tmux_picker_box(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.tmux_pick.as_ref().filter(|p| p.win == win)?;
        let x = (window.viewport_size().width - px(crate::list_picker::WIDTH)) / 2.0;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(x, px(96.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(p.picker.clone()),
            )
            .with_priority(2),
        )
    }
}

/// The session of tmux or Screen a tab shows, for its title.
pub(super) fn tab_note(target: &SshTarget) -> Option<String> {
    let command = target.options.remote_command.as_deref()?;
    match screen::target_of(command) {
        Some(screen::Target::Running {
            name: Some(name), ..
        })
        | Some(screen::Target::Named(name)) => return Some(format!("screen {name}")),
        Some(screen::Target::Running { pid, name: None }) => return Some(format!("screen {pid}")),
        None => {}
    }
    match myxterm_tmux::target_of(command)? {
        Target::Name(n) => Some(format!("tmux {n}")),
        Target::Id(id) => Some(format!("tmux ${id}")),
    }
}

#[cfg(all(test, target_os = "macos"))]
impl Workspace {
    /// The list over the tab in front, as the host's answer `said` fills it.
    pub(super) fn tmux_for_picture(&mut self, said: &[u8], w: &mut Window, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_in(w)) else {
            return;
        };
        let view = t.pane().view.clone();
        let kind = Kind::Tmux;
        let title = kind.title();
        let picker = cx.new(|cx| ListPicker::new(title, Vec::new(), "".into(), true, cx));
        self.tmux_pick = Some(TmuxPick {
            win: self.strips[self.strip_in(w)].win,
            picker: picker.clone(),
            view,
            kind,
            found: Found::Tmux(Vec::new()),
            _sub: cx.subscribe(&picker, |_, _, _: &PickerEvent, _| {}),
            _ask: gpui::Task::ready(()),
        });
        w.focus(&picker.read(cx).focus_handle(cx), cx);
        self.tmux_answered(&picker, Ok(kind.parse(said)), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::BoxFuture;
    use gpui::TestAppContext;
    use myxterm_files::{CommandOutput, OpenError, SftpIo};

    /// A host that prints `0` to the question and hangs up, says nothing (`None`), or refuses (`Err`).
    struct Fake(Result<Option<String>, &'static str>);

    impl Channels for Fake {
        fn is_ready(&self) -> bool {
            true
        }
        fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
            Box::pin(async { Err(OpenError::Failed("no".into())) })
        }
        fn exec(
            &self,
            _: Vec<String>,
            _: Vec<u8>,
            _: usize,
        ) -> BoxFuture<'_, Result<CommandOutput, String>> {
            Box::pin(async { Err("no".into()) })
        }
        fn closed(&self) -> BoxFuture<'static, String> {
            Box::pin(std::future::pending())
        }
        fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
            assert!(
                command == myxterm_tmux::LIST || command == screen::LIST,
                "nothing else is ever sent"
            );
            Box::pin(async move {
                match &self.0 {
                    Err(e) => Err(e.to_string()),
                    Ok(said) => {
                        let (ours, mut theirs) = tokio::io::duplex(1 << 20);
                        match said {
                            Some(t) => {
                                use tokio::io::AsyncWriteExt as _;
                                theirs.write_all(t.as_bytes()).await.expect("write");
                            }
                            // Kept open, and silent.
                            None => std::mem::forget(theirs),
                        }
                        Ok(Box::new(ours) as Box<dyn SftpIo>)
                    }
                }
            })
        }
    }

    #[gpui::test]
    async fn a_host_that_answers_refuses_or_keeps_silent(cx: &mut TestAppContext) {
        let exec = cx.background_executor.clone();
        let say = |t: String| Fake(Ok(Some(t)));
        let text = "Welcome\nMYXTMUX1 tmux 3.4\n$0 1 0 1 web\nMYXTMUX1 end\n";
        let ask = |f: Fake| ask(Kind::Tmux, f, exec.clone());
        let Ok(Said::Sessions(Found::Tmux(list), more)) = ask(say(text.into())).await else {
            panic!("a list");
        };
        assert_eq!((list.len(), more), (1, false));
        let text = "MYXSCRN1 screen\nThere is a screen on:\n\t12.web\t(Attached)\nMYXSCRN1 end\n";
        let got = super::ask(Kind::Screen, say(text.into()), exec.clone()).await;
        assert!(
            matches!(&got, Ok(Said::Sessions(Found::Screen(l), false)) if l.len() == 1),
            "{got:?}"
        );
        assert_eq!(
            ask(say("MYXTMUX1 none\n".into())).await,
            Ok(Said::NotInstalled)
        );
        // Far more than is read: it ends, and nothing of it is taken for a list.
        assert_eq!(ask(say("x".repeat(500_000))).await, Ok(Said::NotUnderstood));
        assert_eq!(
            ask(Fake(Err("prohibited"))).await,
            Err("prohibited".to_owned())
        );
        let silent = exec.spawn(ask(Fake(Ok(None))));
        exec.advance_clock(ANSWER + Duration::from_secs(1));
        assert!(silent.await.is_err());
    }

    #[test]
    fn a_tab_says_which_session_it_shows_and_only_for_our_own_command() {
        let mut t = SshTarget {
            host: "web.example.test".into(),
            ..Default::default()
        };
        assert_eq!(tab_note(&t), None);
        t.options.remote_command = myxterm_tmux::attach(&Target::Name("web 1".into()));
        assert_eq!(tab_note(&t).as_deref(), Some("tmux web 1"));
        t.options.remote_command = screen::open(&screen::Target::Named("main".into()));
        assert_eq!(tab_note(&t).as_deref(), Some("screen main"));
        t.options.remote_command = screen::open(&screen::Target::Running { pid: 7, name: None });
        assert_eq!(tab_note(&t).as_deref(), Some("screen 7"));
        t.options.remote_command = Some("tmux ls".into());
        assert_eq!(tab_note(&t), None, "a command the user typed");
    }

    fn found(text: &str) -> Vec<Session> {
        match myxterm_tmux::parse(format!("MYXTMUX1 tmux 3.4\n{text}MYXTMUX1 end\n").as_bytes()) {
            Answer::Sessions { list, .. } => list,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_list_offers_a_free_name_for_a_new_session() {
        assert_eq!(new_tmux(&[]), "main");
        let f = found("$0 1 0 1 main\n$1 2 1 1 main-2\n$2 3 0 1 web\n");
        assert_eq!(new_tmux(&f), "main-3");
        let r = rows(&f);
        // Each session as it is, then as tabs.
        assert_eq!(r.len(), 8);
        assert_eq!(r[2].detail.as_deref(), Some("2 windows, open elsewhere"));
        assert_eq!((r[2].id.as_ref(), r[3].id.as_ref()), ("1", "tabs 1"));
        assert_eq!(r[6].id.as_ref(), NEW);
        assert_eq!(r[7].id.strip_prefix(TABS), Some(NEW));
    }
    #[test]
    fn screens_of_one_name_are_told_apart_by_their_number() {
        let said = Kind::Screen.parse(
            b"MYXSCRN1 screen\n\t9.main\t(Detached)\n\t12.main\t(Attached)\n\t7.a b\t(Detached)\nMYXSCRN1 end\n",
        );
        let Said::Sessions(f, false) = said else {
            panic!("{said:?}")
        };
        let r = f.rows();
        assert_eq!(
            r.iter().map(|r| r.label.as_ref()).collect::<Vec<_>>(),
            [
                "7.a b",
                "9.main",
                "12.main",
                "New session \u{201C}main-2\u{201D}"
            ]
        );
        assert_eq!(r[1].detail, None);
        assert_eq!(r[2].detail.as_deref(), Some("open elsewhere"));
        for (id, t) in [
            (
                "9",
                screen::Target::Running {
                    pid: 9,
                    name: Some("main".into()),
                },
            ),
            ("7", screen::Target::Running { pid: 7, name: None }),
            (NEW, screen::Target::Named("main-2".into())),
        ] {
            assert_eq!(f.command(id, false), screen::open(&t), "{id}");
            assert!(f.command(id, false).is_some());
        }
        assert_eq!(f.command("8", false), None, "not in the list");
    }
}
