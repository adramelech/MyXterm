//! A tmux session as tabs of our own (TERM-113, docs/design/TMUX_TABS.md): one connection runs tmux in control mode
//! (`crates/tmux-tabs`), every window of the session is a tab here and its panes are that tab's split.
//!
//! tmux owns the arrangement: a split, a new tab, a name, another size or a closed pane is asked of tmux, and the tabs
//! follow what it answers, whoever changed it. Nothing that happens there moves the keyboard to another tab.
//!
//! Closing such a tab only puts it away: its window goes on, on the host. Ending a window or a pane asks first.

use super::*;
use crate::splits::Dir;
use crate::terminal_view::TmuxSignIn;
use futures::StreamExt as _;
use gpui::{CursorStyle, DragMoveEvent, EventEmitter, MouseUpEvent, canvas};
use myxterm_tmux::layout::{Axis, Line, Metrics, Node};
use myxterm_tmux_tabs::{Before, Client, Model, News, Window as TmuxWindow};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Most windows of a session that open as tabs.
const MAX_TABS: usize = 40;
/// Another size goes to tmux when the room has been the same for this long: every program there draws itself anew.
const SETTLE: Duration = Duration::from_millis(120);
/// Beside a line between two panes this much belongs to it.
const GRIP: f32 = 4.0;
/// What a pane needs beside its cells, until it has been drawn once.
const ROOM: (f32, f32) = (16.0, 34.0);

/// Something at a connection to tmux changed.
pub(super) struct Changed;
pub(super) struct Signal;
impl EventEmitter<Changed> for Signal {}

/// A connection to a tmux session, and what its tabs share.
pub(super) struct Group {
    client: Client,
    signal: Entity<Signal>,
    target: SshTarget,
    session: Option<String>,
    link: Option<myxterm_sshterm::EngineLink>,
    /// The terminal that opened the connection: its sign-in, and one of the panes.
    first: gpui::WeakEntity<TerminalView>,
    /// The pane that terminal showed before this connection.
    before: Option<u32>,
    sign_in: Option<TmuxSignIn>,
    server: (u32, u64),
    /// The session shown: its number, and the name it had last.
    known: Option<(u32, String)>,
    /// Windows whose tab the user closed.
    hidden: HashSet<u32>,
    /// Where the user asked for a window or pane, which takes the keyboard when it is there.
    from: Option<Asked>,
    wanted: Option<u32>,
    /// The pane the user has ended here.
    ending: Option<u32>,
    /// The tab of an ended window, for the next window that opens.
    again: Option<u64>,
    /// The room and the cell size of the tab drawn last.
    room: Option<((f32, f32), Metrics)>,
    sent: Vec<(u32, (u16, u16))>,
    settle: Option<gpui::Task<()>>,
    /// Said once: closing keeps the window; there are more windows than tabs.
    said: (bool, bool),
    _sub: Subscription,
    _pump: gpui::Task<()>,
}

/// The pane and the time the user asked for another one.
struct Asked {
    tab: u64,
    view: gpui::WeakEntity<TerminalView>,
    at: Instant,
}

impl Group {
    /// Whether the connection shows the session these tabs are for: the one they had, or the one that was asked for.
    fn is_ours(&self, m: &Model) -> bool {
        let command = self.target.options.remote_command.as_deref();
        match (&self.known, command.and_then(myxterm_tmux::target_of)) {
            // A new server counts its sessions anew, and on the old one a session may have ended and another been made
            // with its name, which is what a tab opened by name asks for.
            (Some((id, name)), _) => {
                *name == m.name || (*id == m.session && self.server == m.server)
            }
            (None, Some(myxterm_tmux::Target::Name(name))) => myxterm_tmux::shown(&name) == m.name,
            (None, Some(myxterm_tmux::Target::Id(id))) => id == m.session,
            (None, None) => false,
        }
    }

    fn over(&self) -> bool {
        self.client.model().end.is_some()
    }
}

/// The tmux window a tab shows.
pub(super) struct Shown {
    client: Client,
    /// `None` after a reconnect to another tmux server: that window is gone.
    window: Option<u32>,
    index: u32,
    name: String,
    session: String,
    /// What is on screen: one pane while it is zoomed.
    shown: Arc<Node>,
    /// What each pane needs beside its cells.
    rooms: HashMap<u32, (f32, f32)>,
    /// The size of a cell when this tab was drawn last.
    cell: Option<Metrics>,
    drag: Option<Drag>,
}

/// A line between two panes being moved: where it would go.
#[derive(Clone, Copy, PartialEq)]
struct Drag {
    line: Line,
    cells: u16,
}

/// What the pointer carries from a line.
#[derive(Clone, Copy)]
struct Grip {
    tab: u64,
    line: Line,
}

struct NoPreview;
impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Files of a pane, on the way to another one of the same tmux window.
struct FilesSeat {
    files: Option<Entity<FilesPanel>>,
    conn: Option<Entity<FileConn>>,
    dock: Option<bool>,
    auto_dock: bool,
}

/// Which of a tab's terminals (`have`: their panes) is drawn in the place of each pane in `ids`. One that makes the
/// connection anew has no pane until it is there: it stays where a pane has no terminal, so what it asks or says about
/// the connection is seen.
fn seats(ids: &[u32], have: &[Option<u32>]) -> Vec<Option<usize>> {
    let mut waiting = (0..have.len()).filter(|&i| have[i].is_none());
    (ids.iter())
        .map(|id| (have.iter().position(|h| h == &Some(*id))).or_else(|| waiting.next()))
        .collect()
}

fn has_files(p: &Pane) -> bool {
    p.files.is_some() || p.conn.is_some()
}

impl FilesSeat {
    fn of(p: Pane) -> Option<Self> {
        has_files(&p).then_some(FilesSeat {
            files: p.files,
            conn: p.conn,
            dock: p.dock,
            auto_dock: p.auto_dock,
        })
    }

    fn sit(self, p: &mut Pane) {
        (p.files, p.conn) = (self.files, self.conn);
        (p.dock, p.auto_dock) = (self.dock, self.auto_dock);
    }
}

/// The tmux window ids of `t`'s panes, in order.
fn pane_ids(t: &TermTab, cx: &App) -> Vec<Option<u32>> {
    (t.panes.iter())
        .map(|p| p.view.read(cx).tmux_pane())
        .collect()
}

/// The cells `line`'s pane gets when the line is dropped `off` px from where it is.
fn cells_after(line: &Line, off: f32, cell: f32) -> u16 {
    let c = f32::from(line.cells) + (off / cell.max(1.0)).round();
    c.clamp(1.0, f32::from(line.most)) as u16
}

impl Workspace {
    fn tmux_group(&self, client: &Client) -> Option<usize> {
        self.tmux.iter().position(|g| g.client.same(client))
    }

    fn term_tab(&self, ti: usize) -> Option<&TermTab> {
        match self.tabs.get(ti) {
            Some(Tab::Terminal(t)) => Some(t),
            _ => None,
        }
    }

    /// Whether tab `ti` shows, or is about to show, a tmux window: its panes come and go by tmux alone.
    pub(super) fn is_tmux(&self, ti: usize, cx: &App) -> bool {
        self.term_tab(ti).is_some_and(|t| {
            t.tmux.is_some() || t.panes.iter().any(|p| p.view.read(cx).tmux().is_some())
        })
    }

    /// The connection of tab `ti` while it works, with its window and its focused pane.
    fn tmux_live(&self, ti: usize, cx: &App) -> Option<(Client, u32, u32)> {
        let t = self.term_tab(ti)?;
        let s = t.tmux.as_ref()?;
        let m = s.client.model();
        let window = s
            .window
            .filter(|w| m.end.is_none() && m.window(*w).is_some())?;
        Some((
            s.client.clone(),
            window,
            t.pane().view.read(cx).tmux_pane()?,
        ))
    }

    /// Every tab on tab `ti`'s connection: itself, and the other windows of its tmux session.
    pub(super) fn tmux_siblings(&self, ti: usize) -> Vec<usize> {
        let Some(s) = self.term_tab(ti).and_then(|t| t.tmux.as_ref()) else {
            return vec![ti];
        };
        (0..self.tabs.len())
            .filter(|&i| self.shows(i, &s.client).is_some())
            .collect()
    }

    /// The window tab `i` shows if it is `client`'s.
    fn shows(&self, i: usize, client: &Client) -> Option<Option<u32>> {
        let s = self.term_tab(i)?.tmux.as_ref()?;
        s.client.same(client).then_some(s.window)
    }

    fn tab_of_window(&self, client: &Client, window: u32) -> Option<usize> {
        (0..self.tabs.len()).find(|&i| self.shows(i, client) == Some(Some(window)))
    }

    /// Says that this belongs to tmux, and does nothing.
    pub(super) fn tmux_refuses(&mut self, cx: &mut Context<Self>) {
        self.banner = Some(
            tr!("This tab shows a tmux window: its panes stay together, as tmux keeps them.")
                .to_owned(),
        );
        cx.notify();
    }

    /// A connection that will run tmux in control mode. `before`: what its terminal showed before a reconnect.
    fn tmux_client(
        &self,
        before: Option<Before>,
        cx: &mut Context<Self>,
    ) -> (Client, Entity<Signal>, Subscription, gpui::Task<()>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let client = Client::again(before, move || {
            let _ = tx.unbounded_send(());
        });
        let signal = cx.new(|_| Signal);
        let sub = self.hub_subscribe(&signal, cx, |ws, s, _: &Changed, window, cx| {
            ws.tmux_changed(s, window, cx)
        });
        let to = signal.downgrade();
        let pump = cx.spawn(async move |_, cx| {
            // At most one is waiting: the client tells once until it is asked.
            while rx.next().await.is_some() {
                if to.update(cx, |_, cx| cx.emit(Changed)).is_err() {
                    break;
                }
            }
        });
        (client, signal, sub, pump)
    }

    /// Before a pane for `target` opens: the connection it is the first terminal of, if it opens a session as tabs.
    pub(super) fn tmux_opening(
        &mut self,
        target: &SshTarget,
        session: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<Client> {
        let command = target.options.remote_command.as_deref()?;
        if !myxterm_tmux::is_control(command) {
            return None;
        }
        let (client, signal, _sub, _pump) = self.tmux_client(None, cx);
        self.tmux.push(Group {
            client: client.clone(),
            signal,
            target: target.clone(),
            session,
            link: None,
            first: gpui::WeakEntity::new_invalid(),
            before: None,
            sign_in: None,
            server: (0, 0),
            known: None,
            hidden: HashSet::new(),
            from: None,
            wanted: None,
            ending: None,
            again: None,
            room: None,
            sent: Vec::new(),
            settle: None,
            said: (false, false),
            _sub,
            _pump,
        });
        Some(client)
    }

    /// The pane that opened `client`'s connection is there; `None`: it couldn't be started.
    pub(super) fn tmux_opened(
        &mut self,
        client: &Client,
        pane: Option<(&Entity<TerminalView>, &myxterm_sshterm::EngineLink)>,
    ) {
        let Some(gi) = self.tmux_group(client) else {
            return;
        };
        match pane {
            Some((view, link)) => {
                let g = &mut self.tmux[gi];
                (g.first, g.link) = (view.downgrade(), Some(link.clone()));
            }
            None => drop(self.tmux.remove(gi)),
        }
    }

    /// Connections that no tab shows any more go.
    fn tmux_sweep(&mut self, cx: &App) {
        let used = |c: &Client| {
            self.tabs.iter().any(|t| match t {
                Tab::Terminal(t) => {
                    t.tmux.as_ref().is_some_and(|s| s.client.same(c))
                        || t.panes
                            .iter()
                            .any(|p| (p.view.read(cx).tmux()).is_some_and(|s| s.client.same(c)))
                }
                _ => false,
            })
        };
        let keep: Vec<bool> = self.tmux.iter().map(|g| used(&g.client)).collect();
        let mut keep = keep.into_iter();
        self.tmux.retain(|g| {
            let stays = keep.next().unwrap_or(true);
            if !stays {
                g.client.detach();
            }
            stays
        });
    }

    /// What is new at a connection: the tabs follow it.
    pub(super) fn tmux_changed(
        &mut self,
        signal: &Entity<Signal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gi) = self.tmux.iter().position(|g| &g.signal == signal) else {
            return;
        };
        let client = self.tmux[gi].client.clone();
        let (model, news) = client.take();
        for n in news {
            let g = &mut self.tmux[gi];
            match n {
                News::Opened { window, pane } => {
                    g.hidden.remove(&window);
                    g.wanted = Some(pane);
                }
                News::Refused(why) => {
                    let again = g.again.take();
                    (g.from, g.wanted) = (None, None);
                    let said = tr!("tmux: {why}", why = why);
                    self.tmux_not_again(again, &said, cx);
                    self.banner = Some(said);
                }
                News::TooMany(_) => {
                    self.banner = Some(
                        tr!("A tmux window has more panes than MyXterm can show. In one terminal the session shows all of them.")
                            .to_owned(),
                    );
                }
            }
        }
        if let Some(end) = &model.end {
            // It may have come and gone between two looks: a reconnect must still know which session it was.
            let g = &self.tmux[gi];
            if model.ready && g.known.is_none() && g.is_ours(&model) {
                self.tmux[gi].known = Some((model.session, model.name.clone()));
                self.tmux[gi].server = model.server;
            }
            // Every pane says it on its own bar. One that waited for this connection has none.
            for i in 0..self.tabs.len() {
                if self.shows(i, &client).is_some() {
                    self.tmux_not_again(self.tabs.get(i).map(Tab::key), &end.text, cx);
                }
            }
            self.tmux_sweep(cx);
            cx.notify();
            return;
        }
        if !model.ready {
            return;
        }
        let g = &self.tmux[gi];
        let anew = g.server != model.server;
        if !g.is_ours(&model) {
            // tmux has put us into another session, whose windows would silently take the place of these.
            client.leave(match anew && g.known.is_some() {
                true => tr!("tmux was started anew on the host. Choose the session again in “tmux sessions of this host”."),
                false => tr!("tmux has gone over to another session. Choose one again in “tmux sessions of this host”."),
            });
            return;
        }
        client.accept();
        let next = anew || (g.known.as_ref()).is_some_and(|(id, _)| *id != model.session);
        self.tmux[gi].known = Some((model.session, model.name.clone()));
        if next {
            // Another session, or a server that counts its windows anew: the tabs of the old one stand for nothing there.
            self.tmux[gi].server = model.server;
            self.tmux[gi].hidden.clear();
            for i in 0..self.tabs.len() {
                if self.shows(i, &client).is_some()
                    && let Some(Tab::Terminal(t)) = self.tabs.get_mut(i)
                    && let Some(s) = &mut t.tmux
                {
                    s.window = None;
                }
            }
        }
        self.tmux_seat_first(gi, &client, &model, cx);
        self.tmux_windows(gi, &client, &model, window, cx);
        self.tmux_gone(&client, &model, window, cx);
        self.tmux_wanted(&client, window, cx);
        self.tmux_sizes(&client, cx);
        cx.notify();
    }

    /// The panes of tab `key` that wait for a reconnect don't get it.
    fn tmux_not_again(&mut self, key: Option<u64>, why: &str, cx: &mut Context<Self>) {
        let Some(t) = (key.and_then(|k| self.tab_index(k))).and_then(|i| self.term_tab(i)) else {
            return;
        };
        for v in t.panes.iter().map(|p| p.view.clone()).collect::<Vec<_>>() {
            if v.read(cx).reconnecting() {
                v.update(cx, |v, cx| v.reconnect_failed(why.to_string(), cx));
            }
        }
    }

    /// The connection's own terminal has its pane now: its tab becomes that pane's window.
    fn tmux_seat_first(
        &mut self,
        gi: usize,
        client: &Client,
        model: &Model,
        cx: &mut Context<Self>,
    ) {
        let (Some(view), Some(pane)) = (self.tmux[gi].first.upgrade(), model.first) else {
            return;
        };
        if view.read(cx).tmux_pane().is_some() {
            return;
        }
        let Some(ti) = self.tab_of_view(&view) else {
            return;
        };
        view.update(cx, |v, cx| v.set_tmux(client.clone(), Some(pane), None, cx));
        self.tmux[gi].sign_in = Some(view.read(cx).sign_in_facts());
        let Some(w) = model.windows.iter().find(|w| w.all.has(pane)) else {
            return;
        };
        // The tab that stood for this window before a reconnect gives way.
        if let Some(old) = self.tab_of_window(client, w.id).filter(|&o| o != ti) {
            self.tmux_drop_tab(old, cx);
        }
        let Some(ti) = self.tab_of_view(&view) else {
            return;
        };
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.tmux = Some(Shown::new(client, w, model));
        }
    }

    /// Every window has its tab, with its panes.
    fn tmux_windows(
        &mut self,
        gi: usize,
        client: &Client,
        model: &Model,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut tabs = (0..self.tabs.len())
            .filter(|&i| self.shows(i, client).is_some())
            .count();
        // New tabs go behind the one of the window before, in the strip where the session is.
        let mut last = None;
        for w in &model.windows {
            if let Some(ti) = self.tab_of_window(client, w.id) {
                self.tmux_panes(gi, ti, w, model, window, cx);
                last = self.tabs.get(ti).map(Tab::key).or(last);
                continue;
            }
            if self.tmux[gi].hidden.contains(&w.id) {
                continue;
            }
            // Reconnect in the tab of an ended window: the new one goes there.
            let wanted = self.tmux[gi].wanted.is_some_and(|p| w.all.has(p));
            if wanted
                && let Some(ti) = (self.tmux[gi].again.take()).and_then(|k| self.tab_index(k))
                && let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
            {
                t.tmux = Some(Shown::new(client, w, model));
                self.tmux_panes(gi, ti, w, model, window, cx);
                last = self.tabs.get(ti).map(Tab::key);
                continue;
            }
            if tabs >= MAX_TABS && !wanted {
                if !std::mem::replace(&mut self.tmux[gi].said.1, true) {
                    self.info = Some(trn!(
                        n = MAX_TABS,
                        one = "This tmux session has more windows than are shown: {n} opened as a tab.",
                        other = "This tmux session has more windows than are shown: {n} opened as tabs."
                    ));
                }
                continue;
            }
            let Some(first) = w.shown.panes().first().map(|p| p.0) else {
                continue;
            };
            let pane = match self.tmux_pane(gi, first, window, cx) {
                Ok(p) => p,
                Err(e) => {
                    self.banner = Some(platform::start_failed_message(&e, self.open_terminals()));
                    return;
                }
            };
            let mut tab = TermTab::single(pane, cx);
            tab.tmux = Some(Shown::new(client, w, model));
            let key = tab.uid;
            let after = (last.and_then(|k| self.tab_index(k)))
                .or_else(|| (0..self.tabs.len()).find(|&i| self.shows(i, client).is_some()));
            match (after, last.is_some()) {
                (Some(i), true) => self.insert_tab(self.strip_of(i), i + 1, Tab::Terminal(tab)),
                (Some(i), false) => self.insert_tab(self.strip_of(i), i, Tab::Terminal(tab)),
                (None, _) => self.push_tab(MAIN_STRIP, Tab::Terminal(tab)),
            };
            tabs += 1;
            last = Some(key);
            if let Some(ti) = self.tab_index(key) {
                self.tmux_panes(gi, ti, w, model, window, cx);
            }
            self.tabs_changed(cx);
        }
    }

    /// A terminal for tmux's pane `id`.
    fn tmux_pane(
        &mut self,
        gi: usize,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Pane> {
        let g = &self.tmux[gi];
        let (client, session, link) = (g.client.clone(), g.session.clone(), g.link.clone());
        let view = TerminalView::open_stream(client.pane(id), Identity::Ssh(g.target.clone()), cx)?;
        let from = g.sign_in.as_ref();
        // The person types here and not in the pane that opened the connection.
        let x = (self.tmux[gi].first.upgrade()).and_then(|v| v.read(cx).x_seat());
        view.update(cx, |v, cx| {
            v.set_tmux(client, Some(id), from, cx);
            if let Some(x) = x {
                v.x_server_is(x, cx);
            }
        });
        let mut pane = self.wire_pane(view, session, window, cx);
        pane.link = link;
        Ok(pane)
    }

    /// Tab `ti` has the panes of `w`, in its order. The focused one stays the focused one while it is there.
    fn tmux_panes(
        &mut self,
        gi: usize,
        ti: usize,
        w: &TmuxWindow,
        model: &Model,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.tmux[gi].client.clone();
        let ids: Vec<u32> = w.all.panes().iter().map(|p| p.0).collect();
        let Some(t) = self.term_tab(ti) else { return };
        let focused = t.pane().view.clone();
        let keyboard = self.tmux_has_keyboard(ti, &focused, window, cx);
        let have = pane_ids(t, cx);
        // Whether the user ended it here: then they know where the keyboard goes.
        let mine = have[t.focused].is_some() && have[t.focused] == self.tmux[gi].ending;
        // After a reconnect the terminals are there and ended: they go on. Not one whose number the connection's own
        // terminal has now: a tmux started anew gives out the same numbers, and a pane has one terminal.
        let (ended, here): (Vec<_>, Vec<_>) = (t.panes.iter().zip(&have))
            .filter_map(|(p, id)| Some((p.view.clone(), (*id).filter(|id| ids.contains(id))?)))
            .partition(|(v, _)| (v.read(cx).tmux()).is_some_and(|s| !s.client.same(&client)));
        let (twice, ended): (Vec<_>, Vec<_>) =
            (ended.into_iter()).partition(|(_, id)| here.iter().any(|h| h.1 == *id));
        for (v, id) in ended {
            let link = self.tmux[gi].link.clone();
            let none = TmuxSignIn::default();
            let from = self.tmux[gi].sign_in.as_ref().unwrap_or(&none);
            let back = v.update(cx, |v, cx| v.tmux_again(client.clone(), id, from, cx));
            match (back, link) {
                (Ok(()), Some(link)) => self.rebind_files(&v, link, cx),
                (Ok(()), None) => {}
                (Err(e), _) => v.update(cx, |v, cx| v.reconnect_failed(e.to_string(), cx)),
            }
        }
        let mut other = have.len() != ids.len();
        let mut files = None;
        for id in ids.iter().filter(|id| !have.contains(&Some(**id))) {
            other = true;
            match self.tmux_pane(gi, *id, window, cx) {
                Ok(p) => {
                    let end = self.term_tab(ti).map_or(0, |t| t.panes.len());
                    self.insert_pane(ti, end, p, None, cx);
                }
                Err(e) => {
                    self.banner = Some(platform::start_failed_message(&e, self.open_terminals()));
                    return;
                }
            }
        }
        while let Some(pi) = self.term_tab(ti).and_then(|t| {
            let gone = |id: Option<u32>| id.is_none_or(|id| !ids.contains(&id));
            (t.panes.iter()).position(|p| {
                gone(p.view.read(cx).tmux_pane()) || twice.iter().any(|t| t.0 == p.view)
            })
        }) {
            other = true;
            // The last one never goes this way: a window has at least one pane, and it is there by now.
            let Some(gone) = self.remove_pane(ti, pi, cx) else {
                break;
            };
            let old = (gone.view.read(cx).tmux()).is_some_and(|s| !s.client.same(&client));
            files = files.or(FilesSeat::of(gone).map(|f| (f, old)));
        }
        let place = |p: &Pane, cx: &App| {
            let id = p.view.read(cx).tmux_pane();
            ids.iter().position(|i| Some(*i) == id)
        };
        let shown = w.shown.clone();
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return;
        };
        t.panes.sort_by_key(|p| place(p, cx));
        // Which panes are drawn may be about to change: "next pane" while one is zoomed is ahead of tmux.
        let same = t.tmux.as_ref().is_some_and(|s| s.shown == shown);
        let on_screen =
            |p: &Pane| same || (p.view.read(cx).tmux_pane()).is_some_and(|id| shown.has(id));
        t.focused = (t.panes.iter())
            .position(|p| p.view == focused && on_screen(p))
            .or_else(|| t.panes.iter().position(on_screen))
            .unwrap_or(0);
        let lost = t.pane().view != focused;
        // The Files of a pane that is gone, with what is open or under way in them, are as good in any other pane:
        // it is the same connection.
        let heir = files
            .filter(|_| !t.panes.iter().any(has_files))
            .map(|(f, old)| {
                f.sit(t.pane_mut());
                (t.pane().view.clone(), old)
            });
        if let Some(s) = &mut t.tmux {
            other |= s.shown != w.shown;
            s.follow(w, model);
        }
        if let Some((view, old)) = heir {
            // Theirs was the connection before this one.
            if let Some(link) = self.tmux[gi].link.clone().filter(|_| old) {
                self.rebind_files(&view, link, cx);
            }
            let asked = (self.term_tab(ti).and_then(|t| t.pane().files.as_ref()))
                .map(|f| f.read(cx).sudo_asked(cx));
            if let Some(asked) = asked {
                view.update(cx, |v, cx| v.set_sudo_asked(asked, cx));
            }
        }
        self.tmux_files_to_front(ti, cx);
        if other {
            self.sync_member_flags(ti, cx);
        }
        // The pane with the keyboard is gone: its neighbour in the same window takes it, as in tmux. Wherever else the
        // keyboard is, in a field or over the terminals, it stays.
        if lost && keyboard {
            if !mine && let Some(t) = self.term_tab(ti) {
                t.pane().view.clone().update(cx, |v, _| v.tmux_hold());
            }
            self.tmux_focus(ti, window, cx);
        }
    }

    /// The panes of a tmux window have one Files between them, for they have one connection: it is with the focused
    /// one, unless Files as root is on, which stays where it was asked for. Whether tab `ti` is such a tab with Files.
    pub(super) fn tmux_files_to_front(&mut self, ti: usize, cx: &mut Context<Self>) -> bool {
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return false;
        };
        if t.tmux.is_none() {
            return false;
        }
        let from = (t.panes.iter().position(|p| p.files.is_some()))
            .or_else(|| t.panes.iter().position(has_files));
        let Some(from) = from else { return false };
        let files = t.panes[from].files.clone();
        let root = files.as_ref().is_some_and(|f| f.read(cx).root_is_on(cx));
        if from != t.focused && !root {
            let p = &mut t.panes[from];
            let seat = FilesSeat {
                files: p.files.take(),
                conn: p.conn.take(),
                dock: p.dock.take(),
                auto_dock: p.auto_dock,
            };
            seat.sit(t.pane_mut());
            let cwd = t.pane().view.read(cx).cwd().cloned();
            if let (Some(f), Some(wd)) = (&files, cwd) {
                f.update(cx, |f, cx| f.set_terminal_cwd(wd, cx));
            }
        }
        files.is_some()
    }

    /// The pane that has `panel` now.
    pub(super) fn view_with_files(
        &self,
        panel: &Entity<FilesPanel>,
    ) -> Option<gpui::WeakEntity<TerminalView>> {
        (0..self.tabs.len())
            .filter_map(|i| self.term_tab(i))
            .flat_map(|t| &t.panes)
            .find(|p| p.files.as_ref() == Some(panel))
            .map(|p| p.view.downgrade())
    }

    /// What `view`'s shell says of its folder goes to its tab's Files, if it is the focused pane of a tmux window.
    pub(super) fn tmux_files_hear(
        &mut self,
        view: &Entity<TerminalView>,
        ev: &TerminalEvent,
        cx: &mut Context<Self>,
    ) {
        if view.read(cx).tmux().is_none() {
            return;
        }
        let files = (self.tab_of_view(view).and_then(|ti| self.term_tab(ti)))
            .filter(|t| &t.pane().view == view)
            .and_then(|t| t.panes.iter().find_map(|p| p.files.clone()));
        let Some(files) = files else { return };
        match ev {
            TerminalEvent::CwdChanged => {
                if let Some(wd) = view.read(cx).cwd().cloned() {
                    files.update(cx, |f, cx| f.set_terminal_cwd(wd, cx));
                }
            }
            _ => files.update(cx, |f, cx| f.terminal_submitted(cx)),
        }
    }

    /// Whether `view` of tab `ti` has the keyboard of the window that shows it, which needn't be `window`.
    fn tmux_has_keyboard(
        &self,
        ti: usize,
        view: &Entity<TerminalView>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_shown(ti) {
            return false;
        }
        let focus = view.focus_handle(cx);
        match self.tmux_other_window(ti, window) {
            None => focus.is_focused(window),
            Some(w) => (w.update(cx, |_, w, _| focus.is_focused(w))).unwrap_or(false),
        }
    }

    /// The window that shows tab `ti`, if it is another one than `window`.
    fn tmux_other_window(&self, ti: usize, window: &Window) -> Option<gpui::AnyWindowHandle> {
        let s = self.strip_of(ti);
        self.strips[s].handle.filter(|_| s != self.strip_in(window))
    }

    /// The keyboard goes to the focused pane of tab `ti`, in the window where that is. No window comes forward.
    fn tmux_focus(&mut self, ti: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focus) = self.term_tab(ti).map(|t| t.pane().view.focus_handle(cx)) else {
            return;
        };
        match self.tmux_other_window(ti, window) {
            None => window.focus(&focus, cx),
            Some(w) => {
                let _ = w.update(cx, |_, w, cx| w.focus(&focus, cx));
            }
        }
        self.settle_dock(self.strip_of(ti), cx);
    }

    /// The tabs of windows that are gone. One in front stays and says so: closing it would put the keyboard, in the
    /// middle of a line, into another tab.
    fn tmux_gone(
        &mut self,
        client: &Client,
        model: &Model,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut went = false;
        while let Some(i) = (0..self.tabs.len()).find(|&i| {
            let gone = |w: Option<u32>| w.is_none_or(|w| model.window(w).is_none());
            self.shows(i, client).is_some_and(gone) && !self.is_shown(i)
        }) {
            self.tmux_drop_tab(i, cx);
            went = true;
        }
        if went {
            self.queue_event(window, cx);
            self.tabs_changed(cx);
        }
    }

    /// Takes tab `i` away without closing anything in it. The tab in front of its strip stays in front.
    fn tmux_drop_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        let s = self.strip_of(i);
        let (pos, at) = (self.active_pos(s), i - self.strip_start(s));
        let gone = self.remove_tab(i);
        self.forget_tab(gone.key());
        #[cfg(feature = "agents")]
        self.agents_tab_closed(&gone, cx);
        #[cfg(not(feature = "agents"))]
        let _ = (&gone, cx);
        if pos > at {
            self.set_active_pos(s, pos - 1);
        }
    }

    /// The window or pane the user just asked for takes the keyboard, if they are still where they asked.
    fn tmux_wanted(&mut self, client: &Client, window: &mut Window, cx: &mut Context<Self>) {
        let Some(gi) = self.tmux_group(client) else {
            return;
        };
        let Some(pane) = self.tmux[gi].wanted else {
            return;
        };
        let found = (0..self.tabs.len()).find_map(|i| {
            self.shows(i, client)?;
            let at = pane_ids(self.term_tab(i)?, cx)
                .iter()
                .position(|p| *p == Some(pane))?;
            Some((i, at))
        });
        let Some((ti, pi)) = found else {
            return; // its window is told in a moment
        };
        let g = &mut self.tmux[gi];
        g.wanted = None;
        let from = g.from.take();
        // They may have gone on typing, clicked elsewhere or opened something since: then it is just there.
        let still = from.is_some_and(|a| {
            let (Some(from), Some(view)) = (self.tab_index(a.tab), a.view.upgrade()) else {
                return false;
            };
            self.tmux_has_keyboard(from, &view, window, cx) && !view.read(cx).typed_since(a.at)
        });
        if (still || !self.is_shown(ti))
            && let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
        {
            t.focused = pi;
        }
        if !still {
            return;
        }
        if self.is_shown(ti) {
            return self.tmux_focus(ti, window, cx);
        }
        // In the window it was asked in, which doesn't come forward for it.
        match self.tmux_other_window(ti, window) {
            None => self.activate(ti, window, cx),
            Some(_) => {
                let (win, key) = (self.strips[self.strip_of(ti)].win, self.tabs[ti].key());
                self.in_strip(win, cx, move |ws, window, cx| {
                    if let Some(i) = ws.tab_index(key) {
                        ws.activate(i, window, cx);
                    }
                });
            }
        }
    }

    /// The room every window has goes to tmux: at once the first time, then when it has settled.
    fn tmux_sizes(&mut self, client: &Client, cx: &mut Context<Self>) {
        let Some(gi) = self.tmux_group(client) else {
            return;
        };
        let wanted = self.tmux_wanted_sizes(gi);
        let g = &mut self.tmux[gi];
        if wanted.is_empty() || (wanted == g.sent && g.settle.is_none()) {
            return;
        }
        if g.sent.is_empty() {
            g.client.set_sizes(wanted.clone());
            g.sent = wanted;
            return;
        }
        let client = client.clone();
        g.settle = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = ws.update(cx, |ws, _| {
                if let Some(gi) = ws.tmux_group(&client) {
                    let wanted = ws.tmux_wanted_sizes(gi);
                    let g = &mut ws.tmux[gi];
                    g.settle = None;
                    if wanted != g.sent {
                        client.set_sizes(wanted.clone());
                        g.sent = wanted;
                    }
                }
            });
        }));
    }

    fn tmux_wanted_sizes(&self, gi: usize) -> Vec<(u32, (u16, u16))> {
        let g = &self.tmux[gi];
        let Some((room, any)) = &g.room else {
            return Vec::new();
        };
        let area = |i: usize| self.term_tab(i).and_then(|t| t.area.get());
        // A tab that isn't drawn has the room of the one in front of it in its window, if that is the session's too.
        let front = |i: usize| {
            let f = self.active_of(self.strip_of(i));
            self.shows(f, &g.client).and_then(|_| area(f))
        };
        (0..self.tabs.len())
            .filter_map(|i| {
                let window = self.shows(i, &g.client)??;
                let s = self.term_tab(i)?.tmux.as_ref()?;
                let m = s.cell.as_ref().unwrap_or(any);
                let area = front(i).unwrap_or(*room);
                Some((window, s.shown.fit(area, m, &|id| s.room(id))))
            })
            .collect()
    }

    /// Tab `key` was drawn: its panes need this beside their cells.
    fn tmux_drawn(
        &mut self,
        key: u64,
        area: (f32, f32),
        rooms: HashMap<u32, (f32, f32)>,
        m: Metrics,
        cx: &mut Context<Self>,
    ) {
        let Some(ti) = self.tab_index(key) else {
            return;
        };
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return;
        };
        let Some(s) = &mut t.tmux else { return };
        s.rooms.extend(rooms);
        s.cell = Some(m);
        #[cfg(test)]
        tests::drawn_once();
        let client = s.client.clone();
        if let Some(gi) = self.tmux_group(&client) {
            self.tmux[gi].room = Some((area, m));
        }
        self.tmux_sizes(&client, cx);
        cx.notify();
    }

    // What the user does.

    /// A split in a tmux tab is tmux's. `false`: this isn't one.
    pub(super) fn tmux_split(&mut self, ti: usize, below: bool, cx: &mut Context<Self>) -> bool {
        if !self.is_tmux(ti, cx) {
            return false;
        }
        match self.tmux_live(ti, cx) {
            Some((client, window, _))
                if (client.model().window(window))
                    .is_some_and(|w| w.all.panes().len() >= myxterm_tmux::layout::MAX_PANES) =>
            {
                self.banner = Some(tr!(
                    "This tmux window has as many panes as MyXterm can show ({n}).",
                    n = myxterm_tmux::layout::MAX_PANES
                ));
                cx.notify();
            }
            Some((client, _, pane)) => {
                client.split(pane, below);
                self.tmux_asked_from(&client, ti);
            }
            None => self.tmux_not_now(cx),
        }
        true
    }

    /// The next window or pane that opens was asked for in tab `ti`.
    fn tmux_asked_from(&mut self, client: &Client, ti: usize) {
        let from = self.term_tab(ti).map(|t| Asked {
            tab: t.uid,
            view: t.pane().view.downgrade(),
            at: Instant::now(),
        });
        if let Some(gi) = self.tmux_group(client) {
            self.tmux[gi].from = from;
        }
    }

    fn tmux_not_now(&mut self, cx: &mut Context<Self>) {
        self.banner = Some(tr!("This tab isn't connected to tmux now.").to_owned());
        cx.notify();
    }

    /// "Duplicate" in a tmux tab: a new window behind it.
    pub(super) fn tmux_new_window(&mut self, ti: usize, cx: &mut Context<Self>) -> bool {
        if !self.is_tmux(ti, cx) {
            return false;
        }
        match self.tmux_live(ti, cx) {
            Some((client, window, _)) => {
                client.new_window(window);
                self.tmux_asked_from(&client, ti);
            }
            None => self.tmux_not_now(cx),
        }
        true
    }

    /// The name tmux gives the window of tab `ti`; it comes back as the tab's.
    pub(super) fn tmux_rename(
        &mut self,
        ti: usize,
        name: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.term_tab(ti).is_none_or(|t| t.tmux.is_none()) {
            return false;
        }
        match (self.tmux_live(ti, cx), name) {
            (Some((client, window, _)), Some(name)) => client.rename(window, name),
            (None, Some(_)) => self.tmux_not_now(cx),
            (_, None) => {}
        }
        true
    }

    pub(super) fn tmux_equal(&mut self, ti: usize, cx: &mut Context<Self>) -> bool {
        self.tmux_do(ti, cx, |c, window, _| c.equal(window))
    }

    pub(super) fn tmux_next_layout(&mut self, ti: usize, cx: &mut Context<Self>) -> bool {
        self.tmux_do(ti, cx, |c, window, _| c.next_layout(window))
    }

    /// "Move divider" by the keyboard: one step is a twentieth of the room, as in our own splits.
    pub(super) fn tmux_nudge(&mut self, ti: usize, dir: Dir, cx: &mut Context<Self>) -> bool {
        let whole = (self.term_tab(ti))
            .and_then(|t| t.tmux.as_ref())
            .map_or((80, 24), |s| (s.shown.w, s.shown.h));
        let (axis, right, cells) = match dir {
            Dir::Left => (Axis::Cols, false, whole.0),
            Dir::Right => (Axis::Cols, true, whole.0),
            Dir::Up => (Axis::Rows, false, whole.1),
            Dir::Down => (Axis::Rows, true, whole.1),
        };
        self.tmux_do(ti, cx, |c, _, pane| {
            c.nudge(pane, axis, right, (cells / 20).max(1))
        })
    }

    /// "Zoom": only the focused pane of its window, or all of them again.
    pub(super) fn tmux_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ti = self.active_in(window);
        if !self.tmux_do(ti, cx, |c, _, pane| c.zoom(pane)) {
            self.tmux_only(cx);
        }
    }

    fn tmux_only(&mut self, cx: &mut Context<Self>) {
        self.banner = Some(
            tr!("This works in a tab that shows a tmux window: open tmux sessions of this host, then one as tabs.")
                .to_owned(),
        );
        cx.notify();
    }

    fn tmux_do(
        &mut self,
        ti: usize,
        cx: &mut Context<Self>,
        f: impl FnOnce(&Client, u32, u32),
    ) -> bool {
        if !self.is_tmux(ti, cx) {
            return false;
        }
        match self.tmux_live(ti, cx) {
            Some((client, window, pane)) => f(&client, window, pane),
            None => self.tmux_not_now(cx),
        }
        true
    }

    /// Next or previous pane: while one is zoomed, all of them come back first.
    pub(super) fn tmux_unzoom(&mut self, ti: usize, cx: &App) {
        let zoomed =
            |t: &TermTab| (t.tmux.as_ref()).is_some_and(|s| s.shown.panes().len() < t.panes.len());
        if self.term_tab(ti).is_some_and(zoomed)
            && let Some((client, _, pane)) = self.tmux_live(ti, cx)
        {
            client.zoom(pane);
        }
    }

    /// Ending the focused window of tmux with all that runs in it asks first.
    pub(super) fn request_tmux_kill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ti = self.active_in(window);
        if !self.is_tmux(ti, cx) {
            return self.tmux_only(cx);
        }
        if self.tmux_live(ti, cx).is_none() {
            return self.tmux_not_now(cx);
        }
        if self.sheet_taken_elsewhere(window, cx) {
            return;
        }
        self.claim_sheet(window);
        self.menu = None;
        self.pending_pane = None;
        self.pending_quit = false;
        self.pending_disconnect = false;
        self.pending_tmux_kill = true;
        self.pending_close = Some(self.keys_of(&[ti]));
        self.close_on_confirm = false;
        window.focus(&self.close_focus, cx);
        cx.notify();
    }

    /// The question was answered with yes.
    pub(super) fn tmux_kill(&mut self, ti: usize, cx: &mut Context<Self>) {
        if let Some((client, window, _)) = self.tmux_live(ti, cx) {
            client.kill_window(window);
        }
    }

    /// Closing the live pane `view` of a tmux split, after the question: tmux ends it, and the tab follows.
    pub(super) fn tmux_kill_pane(&mut self, view: &Entity<TerminalView>, cx: &App) -> bool {
        let v = view.read(cx);
        let Some(s) = v.tmux().filter(|_| !v.exited()) else {
            return false;
        };
        match s.pane {
            Some(pane) if !s.client.model().end.is_some() => {
                let client = s.client.clone();
                client.kill_pane(pane);
                if let Some(gi) = self.tmux_group(&client) {
                    self.tmux[gi].ending = Some(pane);
                }
                true
            }
            _ => false,
        }
    }

    /// What the close sheet says when it ends something in tmux; `None`: it doesn't.
    pub(super) fn tmux_sheet(&self, tabs: &[usize], cx: &App) -> Option<crate::close_sheet::Sheet> {
        use crate::close_sheet::{Scope, sheet_with_runs};
        if let Some(view) = &self.pending_pane {
            let v = view.read(cx);
            v.tmux().filter(|s| s.pane.is_some() && !v.exited())?;
            let p = (self.tabs.iter())
                .filter_map(|t| match t {
                    Tab::Terminal(t) => t.panes.iter().find(|p| &p.view == view),
                    _ => None,
                })
                .next()?;
            let mut s = sheet_with_runs(&Scope::Pane, &[self.closing_pane(p, cx)], 0);
            s.title = tr!(safety, "End this tmux pane?").to_owned();
            s.body = tr!(
                safety,
                "The program in it ends on the host, also for others who have this tmux session open:"
            )
            .to_owned();
            s.tail = String::new();
            return Some(s);
        }
        if !self.pending_tmux_kill {
            return None;
        }
        let t = self.term_tab(*tabs.first()?)?;
        let name = &t.tmux.as_ref()?.name;
        let mut s = sheet_with_runs(&Scope::Pane, &[self.closing_pane(t.pane(), cx)], 0);
        s.title = tr!(
            safety,
            "End the tmux window \u{201c}{name}\u{201d}?",
            name = name
        );
        s.body = trn!(
            safety,
            n = t.panes.len(),
            one = "What runs in its {n} pane ends on the host, also for others who have this tmux session open:",
            other = "What runs in its {n} panes ends on the host, also for others who have this tmux session open:"
        );
        s.tail = String::new();
        Some(s)
    }

    /// Closing tab `ti` ends nothing on the host and stops nothing here: no question.
    pub(super) fn tmux_closes_quietly(&self, ti: usize, cx: &App) -> bool {
        self.term_tab(ti).is_some_and(|t| {
            t.tmux.is_some()
                && t.panes.iter().filter_map(|p| p.conn.as_ref()).all(|c| {
                    let c = c.read(cx);
                    c.transfers.active.is_empty() && c.ops_in_flight() == 0
                })
        })
    }

    /// Tab `ti` closes. `true`: it showed a tmux window, which goes on; there is nothing to reopen here, "tmux
    /// sessions of this host" brings it back.
    pub(super) fn tmux_closing(&mut self, ti: usize, cx: &App) -> bool {
        let Some(t) = self.term_tab(ti) else {
            return false;
        };
        let Some(s) = t.tmux.as_ref() else {
            // It never got as far as tmux, or not yet: the connection ends with its tab.
            let client =
                (t.panes.iter()).find_map(|p| p.view.read(cx).tmux().map(|s| s.client.clone()));
            if let Some(gi) = client.and_then(|c| self.tmux_group(&c)) {
                self.tmux.remove(gi).client.detach();
            }
            return false;
        };
        let (client, window) = (s.client.clone(), s.window);
        let last = self.tmux_siblings(ti).len() == 1;
        let Some(gi) = self.tmux_group(&client) else {
            return true;
        };
        let g = &mut self.tmux[gi];
        let live = !g.over() && window.is_some_and(|w| g.client.model().window(w).is_some());
        g.hidden.extend(window);
        if live && !std::mem::replace(&mut g.said.0, true) {
            self.info = Some(
                tr!("The tmux window keeps running on the host. \u{201c}tmux sessions of this host\u{201d} opens it again.")
                    .to_owned(),
            );
        }
        if last {
            client.detach();
            self.tmux.remove(gi);
        }
        true
    }

    /// After a Disconnect: tmux goes on without us.
    pub(super) fn tmux_detach(&mut self, ti: usize) {
        if let Some(s) = self.term_tab(ti).and_then(|t| t.tmux.as_ref()) {
            s.client.detach();
        }
    }

    /// The tmux session `id` of `target` is open as tabs: its closed ones come back. `false`: it isn't open, or only
    /// for another saved session than `session`: those tabs have that one's name, colour and PROD mark.
    pub(super) fn tmux_show_again(
        &mut self,
        target: &SshTarget,
        session: Option<&str>,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(gi) = self.tmux.iter().position(|g| {
            let m = g.client.model();
            m.end.is_none()
                && m.ready
                && m.session == id
                && g.session.as_deref() == session
                && (
                    &g.target.host,
                    g.target.port,
                    &g.target.user,
                    &g.target.jump,
                ) == (&target.host, target.port, &target.user, &target.jump)
                // The same address on another route is another machine.
                && crate::place::Via::of(&g.target.options)
                    == crate::place::Via::of(&target.options)
        }) else {
            return false;
        };
        self.tmux[gi].hidden.clear();
        let (client, signal) = (self.tmux[gi].client.clone(), self.tmux[gi].signal.clone());
        self.tmux_changed(&signal, window, cx);
        let tab = (0..self.tabs.len()).find(|&i| self.shows(i, &client).is_some());
        let first = || {
            let v = self.tmux.get(gi)?.first.upgrade()?;
            self.tab_of_view(&v)
        };
        if let Some(i) = tab.or_else(first) {
            self.activate(i, window, cx);
        }
        true
    }

    /// Reconnect in a tab whose connection still works: only its window has ended, so a new one opens in its place.
    /// `false`: the connection itself is gone, or this is no tmux tab.
    pub(super) fn tmux_reopen_window(
        &mut self,
        view: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(client) = view.read(cx).tmux().map(|s| s.client.clone()) else {
            return false;
        };
        let Some(ti) = self.tab_of_view(view) else {
            return false;
        };
        // After a lost connection the tabs already belong to the new one, which another of them opened.
        let client =
            (self.term_tab(ti).and_then(|t| t.tmux.as_ref())).map_or(client, |s| s.client.clone());
        let m = client.model();
        if m.end.is_some() {
            return false;
        }
        let after = m.windows.iter().map(|w| w.id).next_back();
        if let (Some(after), Some(gi)) = (after, self.tmux_group(&client)) {
            self.tmux[gi].again = self.tabs.get(ti).map(Tab::key);
            client.new_window(after);
            self.tmux_asked_from(&client, ti);
        }
        // Without windows yet: the connection is being made, and this pane goes on with it.
        true
    }

    /// The stream of a reconnect in `view`, if it is one of a tmux session's: it carries the whole session, and the
    /// other tabs go on when it is there.
    pub(super) fn tmux_reconnect(
        &mut self,
        view: &Entity<TerminalView>,
        identity: &Identity,
        spec: myxterm_terminal::StreamSpec,
        link: Option<&myxterm_sshterm::EngineLink>,
        cx: &mut Context<Self>,
    ) -> myxterm_terminal::StreamSpec {
        let command = match identity {
            Identity::Ssh(t) => t.options.remote_command.as_deref(),
            _ => None,
        };
        if !command.is_some_and(myxterm_tmux::is_control) {
            return spec;
        }
        let (old, pane) = match view.read(cx).tmux() {
            Some(s) => (Some(s.client.clone()), s.pane),
            None => (None, None),
        };
        let known = old.as_ref().and_then(|c| self.tmux_group(c));
        // A reconnect that failed had no pane yet: the next one goes on for the same.
        let pane = pane.or_else(|| {
            let g = &self.tmux[known?];
            g.before
                .filter(|_| g.first.upgrade().as_ref() == Some(view))
        });
        let before = known.zip(pane).and_then(|(gi, pane)| {
            let t = self.term_tab(self.tab_of_view(view)?)?;
            Some(Before {
                server: self.tmux[gi].server,
                pane,
                window: t.tmux.as_ref()?.index,
                place: t.panes.iter().position(|p| &p.view == view)?,
            })
        });
        let (client, signal, sub, pump) = self.tmux_client(before, cx);
        let gi = match known {
            Some(gi) => gi,
            None => {
                let Identity::Ssh(target) = identity else {
                    return spec;
                };
                let session = (self.tab_of_view(view).and_then(|ti| self.term_tab(ti)))
                    .and_then(|t| t.panes.iter().find(|p| &p.view == view))
                    .and_then(|p| p.session.clone());
                self.tmux_opening(target, session, cx);
                self.tmux.len() - 1
            }
        };
        let g = &mut self.tmux[gi];
        g.client = client.clone();
        (g.signal, g._sub, g._pump) = (signal, sub, pump);
        (g.first, g.link) = (view.downgrade(), link.cloned());
        (g.from, g.wanted, g.again) = (None, None, None);
        g.ending = None;
        (g.sent, g.settle) = (Vec::new(), None);
        g.before = pane;
        (self.banner).take_if(|b| b.as_str() == tr!("This tab isn't connected to tmux now."));
        if let Some(old) = old {
            for i in 0..self.tabs.len() {
                if self.shows(i, &old).is_some()
                    && let Some(Tab::Terminal(t)) = self.tabs.get_mut(i)
                    && let Some(s) = &mut t.tmux
                {
                    s.client = client.clone();
                }
            }
        }
        let spec = client.gateway(spec);
        view.update(cx, |v, cx| v.set_tmux(client, None, None, cx));
        spec
    }

    /// The tab's title: the host, then tmux's own way to name a window.
    pub(super) fn tmux_title(&self, t: &TermTab, cx: &App) -> Option<String> {
        let s = t.tmux.as_ref()?;
        let place = self.short_title(t.panes.first()?, cx);
        let (session, index, name) = (&s.session, s.index, &s.name);
        Some(format!("{place} \u{00B7} {session}:{index} {name}")) // l10n: not-ui names from the host
    }

    /// The tab saves as one plain pane of its host, once for the whole session.
    pub(super) fn tmux_saves(&self, t: &TermTab) -> Option<bool> {
        let s = t.tmux.as_ref()?;
        let first = (0..self.tabs.len())
            .filter(|&i| self.shows(i, &s.client).is_some())
            .find_map(|i| self.term_tab(i).map(|t| t.uid));
        Some(first == Some(t.uid))
    }

    // Drawing.

    /// The panes of a tmux window where tmux has them, each with its own strip, and the lines between them.
    pub(super) fn tmux_grid(
        &self,
        t: &TermTab,
        s: &Shown,
        fill: &mut pane_split::FillPane<'_, Workspace>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        #[cfg(test)]
        tests::rendered_once();
        let (room, m) = (self.tmux_group(&s.client))
            .and_then(|gi| self.tmux[gi].room)
            .unwrap_or((
                (800.0, 500.0),
                Metrics {
                    cell_w: 8.0,
                    cell_h: 16.0,
                    gap: crate::splits::GAP,
                },
            ));
        let m = s.cell.unwrap_or(m);
        let area = t.area.get().unwrap_or(room);
        let placed = s.shown.place(area, &m, &|id| s.room(id));
        let key = t.uid;
        let mut g = div()
            .id("tmux-grid")
            .debug_selector(|| "tmux-grid".into())
            .relative()
            .size_full()
            .overflow_hidden()
            .on_drag_move(cx.listener(|ws, ev: &DragMoveEvent<Grip>, _, cx| ws.tmux_drag(ev, cx)))
            .capture_any_mouse_up(
                cx.listener(move |ws, _: &MouseUpEvent, _, cx| ws.tmux_drop_line(key, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |ws, _: &MouseUpEvent, _, cx| ws.tmux_drop_line(key, cx)),
            );
        let mut drawn = Vec::new();
        let ids: Vec<u32> = placed.panes.iter().map(|p| p.0).collect();
        let seats = seats(&ids, &pane_ids(t, cx));
        for ((id, r), seat) in placed.panes.iter().zip(seats) {
            let Some(i) = seat else {
                continue; // it is on its way
            };
            drawn.push((*id, t.panes[i].view.clone(), r.h));
            let frame = div()
                .id(("pane", i))
                .absolute()
                .left(px(r.x))
                .top(px(r.y))
                .w(px(r.w))
                .h(px(r.h))
                .overflow_hidden()
                .flex();
            g = g.child(fill(frame, i, cx));
        }
        for (k, line) in placed.lines.iter().enumerate() {
            g = g.child(tmux_line(key, k, *line, cx));
        }
        if let Some(d) = s.drag.filter(|_| cx.has_active_drag()) {
            let off = f32::from(d.cells) - f32::from(d.line.cells);
            let mut r = d.line.rect;
            match d.line.axis {
                Axis::Cols => r.x += off * m.cell_w,
                Axis::Rows => r.y += off * m.cell_h,
            }
            g = g.child(
                div()
                    .debug_selector(|| "tmux-line-to".into())
                    .absolute()
                    .left(px(r.x - 0.5))
                    .top(px(r.y - 0.5))
                    .w(px(r.w + 1.0))
                    .h(px(r.h + 1.0))
                    .bg(c(color::ACCENT)),
            );
        }
        // Last, so every terminal has its bounds: what the panes need beside their cells, and the room there is.
        let ws = cx.weak_entity();
        let cell = t.area.clone();
        // Against what this tab had: another window may show another tab of the session, with another room.
        let (rooms, had) = (s.rooms.clone(), s.cell);
        g.child(
            canvas(
                move |b, _, cx| {
                    let area = (f32::from(b.size.width), f32::from(b.size.height));
                    let before = cell.replace(Some(area));
                    let mut now = HashMap::new();
                    let mut metrics = None;
                    for (id, view, h) in &drawn {
                        if let Some((m, room)) = view.read(cx).tmux_room(*h) {
                            metrics = Some(m);
                            now.insert(*id, room);
                        }
                    }
                    let same = |a: &(f32, f32), b: &(f32, f32)| {
                        (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5
                    };
                    let Some(m) = metrics else { return };
                    let known = (now.iter())
                        .all(|(id, r)| rooms.get(id).is_some_and(|known| same(known, r)));
                    if known && before.is_some_and(|b| same(&area, &b)) && had == Some(m) {
                        return;
                    }
                    let ws = ws.clone();
                    cx.defer(move |cx| {
                        let _ = ws.update(cx, |ws, cx| ws.tmux_drawn(key, area, now, m, cx));
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
    }

    fn tmux_drag(&mut self, ev: &DragMoveEvent<Grip>, cx: &mut Context<Self>) {
        let grip = *ev.drag(cx);
        let at = ev.event.position - ev.bounds.origin;
        let Some(ti) = self.tab_index(grip.tab) else {
            return;
        };
        let Some(m) = (self.term_tab(ti).and_then(|t| t.tmux.as_ref())).and_then(|s| s.cell) else {
            return;
        };
        let line = grip.line;
        let cells = match line.axis {
            Axis::Cols => cells_after(&line, f32::from(at.x) - line.rect.x, m.cell_w),
            Axis::Rows => cells_after(&line, f32::from(at.y) - line.rect.y, m.cell_h),
        };
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
            && let Some(s) = &mut t.tmux
            && s.drag != Some(Drag { line, cells })
        {
            s.drag = Some(Drag { line, cells });
            cx.notify();
        }
    }

    /// The line was let go: one new size, however far it went.
    fn tmux_drop_line(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(ti) = self.tab_index(key) else {
            return;
        };
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
            && let Some(s) = &mut t.tmux
            && let Some(d) = s.drag.take()
        {
            if let Some(pane) = d.line.pane.filter(|_| d.cells != d.line.cells) {
                s.client.resize_pane(pane, d.line.axis, d.cells);
            }
            cx.notify();
        }
    }
}

/// The line between two panes, with what belongs to it on both sides.
fn tmux_line(key: u64, k: usize, line: Line, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let r = line.rect;
    let (dx, dy) = match line.axis {
        Axis::Cols => (GRIP, 0.0),
        Axis::Rows => (0.0, GRIP),
    };
    let seen = div()
        .absolute()
        .left(px(dx))
        .top(px(dy))
        .w(px(r.w))
        .h(px(r.h))
        .bg(c(color::SEPARATOR));
    let d = div()
        .id(("tmux-line", k))
        .debug_selector(move || format!("tmux-line-{k}"))
        .absolute()
        .left(px(r.x - dx))
        .top(px(r.y - dy))
        .w(px(r.w + 2.0 * dx))
        .h(px(r.h + 2.0 * dy))
        .child(seen);
    if line.pane.is_none() {
        return d.into_any_element();
    }
    d.occlude()
        .cursor(match line.axis {
            Axis::Cols => CursorStyle::ResizeLeftRight,
            Axis::Rows => CursorStyle::ResizeUpDown,
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                if ev.click_count >= 2
                    && let Some(ti) = ws.tab_index(key)
                {
                    ws.tmux_equal(ti, cx);
                }
            }),
        )
        .on_drag(Grip { tab: key, line }, |_, _, _, cx| cx.new(|_| NoPreview))
        .tooltip(crate::files_panel::tip(
            tr!("Drag to resize · double-click for equal sizes"),
            &[],
        ))
        .into_any_element()
}

impl Shown {
    fn new(client: &Client, w: &TmuxWindow, model: &Model) -> Shown {
        Shown {
            client: client.clone(),
            window: Some(w.id),
            index: w.index,
            name: w.name.clone(),
            session: model.name.clone(),
            shown: w.shown.clone(),
            rooms: HashMap::new(),
            cell: None,
            drag: None,
        }
    }

    fn follow(&mut self, w: &TmuxWindow, model: &Model) {
        (self.window, self.index) = (Some(w.id), w.index);
        self.name.clone_from(&w.name);
        self.session.clone_from(&model.name);
        self.shown = w.shown.clone();
    }

    fn room(&self, id: u32) -> (f32, f32) {
        let any = || self.rooms.values().next().copied();
        self.rooms.get(&id).copied().or_else(any).unwrap_or(ROOM)
    }
}

#[cfg(test)]
#[path = "tmux_tabs_tests.rs"]
mod tests;
