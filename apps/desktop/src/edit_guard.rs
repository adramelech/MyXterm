//! Files open in a local editor (SFTP-006) at the workspace level: the close / quit card for changed copies
//! (SFTP_EDIT_R1 M8), the look at the copies when the window becomes active, the palette's "Edit in local editor",
//! and the end of the run.
//!
//! The card never uploads (no "Upload all") and never discards by default: Cancel is selected first, "keep" leaves
//! the copies for the next start (listed once in Files there), and "Discard" names the count and, on PROD, needs a
//! second press.

use super::*;

/// What the close / quit was, to go on with once the card is answered.
pub(super) enum GuardThen {
    /// Quit, or the window's close button (`window_close`): then only this window closes, as it would have.
    Quit {
        window_close: bool,
    },
    /// The tabs (by key).
    Close(Vec<u64>),
    Pane(Entity<TerminalView>),
    /// Copies stay for the next start by themselves: only texts are asked about.
    Restart(settings_restart::RestartFor),
}

/// What ends, for the title of the card.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ends {
    Tabs,
    App,
    /// And comes back.
    Restarts,
}

/// At most this many file lines on the card; the rest are counted.
const MAX_LINES: usize = 6;

pub(super) struct EditsGuard {
    conns: Vec<Entity<FileConn>>,
    then: GuardThen,
    /// "name: /path on host", one per changed copy.
    lines: Vec<String>,
    count: usize,
    /// Not copies but unsaved texts of editor tabs (EDIT-001), by tab: they can't be kept.
    texts: Vec<(u64, myxterm_editor::TextId)>,
    prod: bool,
    /// How many are copies of files opened as root (SFTP-101): none of those is kept. With nothing else there is no
    /// second button.
    as_root: usize,
    /// 0 Cancel, 1 keep, 2 discard.
    selected: usize,
    armed: bool,
    pub(super) focus: FocusHandle,
    /// Issue #342 (Fable M-1): the window it was asked in, the only one that draws it (its keyboard is there).
    pub(super) win: super::strips::WinId,
}

impl EditsGuard {
    /// Cancel, keep and discard; without keep when all are copies of files opened as root.
    fn buttons(&self) -> &'static [usize] {
        if self.keeps() { &[0, 1, 2] } else { &[0, 2] }
    }

    fn keeps(&self) -> bool {
        self.texts.is_empty() && self.as_root < self.count
    }

    /// Whether button `i` deletes a changed copy: on PROD it then needs a second press.
    fn deletes(&self, i: usize) -> bool {
        i == 2 || i == 1 && self.as_root > 0
    }

    fn step(&mut self, by: usize) {
        let all = self.buttons();
        let at = all.iter().position(|b| *b == self.selected).unwrap_or(0);
        self.selected = all[(at + by) % all.len()];
        self.armed = false;
    }
}

#[cfg(test)]
impl EditsGuard {
    pub(super) fn at_for_test(&self) -> (usize, usize) {
        (self.selected, self.as_root)
    }

    pub(super) fn lines_for_test(&self) -> &[String] {
        &self.lines
    }
}

/// The pane's file connections: its own, and that of Files as root.
fn conns_in(p: &Pane, cx: &App) -> Vec<Entity<FileConn>> {
    let root = p.files.as_ref().and_then(|f| f.read(cx).root_conn(cx));
    p.conn.iter().cloned().chain(root).collect()
}

/// The card's words (pure, tested).
pub(super) fn guard_text(quit: bool, count: usize) -> (String, String, String, String) {
    let title = if quit {
        trn!(
            safety,
            n = count,
            one = "Quit with {n} edited file not uploaded?",
            other = "Quit with {n} edited files not uploaded?"
        )
    } else {
        trn!(
            safety,
            n = count,
            one = "Close with {n} edited file not uploaded?",
            other = "Close with {n} edited files not uploaded?"
        )
    };
    let body = if count == 1 {
        tr!(
            safety,
            "Your changes are only in the copy on this computer:"
        )
    } else {
        tr!(
            safety,
            "Your changes are only in the copies on this computer:"
        )
    };
    let keep = if quit {
        tr!(button, "Quit and keep the copies")
    } else {
        tr!(button, "Close and keep the copies")
    }
    .to_string();
    let discard = trn!(
        safety,
        n = count,
        one = "Discard {n} copy",
        other = "Discard {n} copies"
    );
    (title, body.to_string(), keep, discard)
}

/// The same for texts of editor tabs that were not saved.
pub(super) fn text_guard_text(ends: Ends, count: usize) -> (String, String, String, String) {
    let title = match ends {
        Ends::Restarts => trn!(
            safety,
            n = count,
            one = "Restart with {n} file not saved?",
            other = "Restart with {n} files not saved?"
        ),
        Ends::App => trn!(
            safety,
            n = count,
            one = "Quit with {n} file not saved?",
            other = "Quit with {n} files not saved?"
        ),
        Ends::Tabs => trn!(
            safety,
            n = count,
            one = "Close with {n} file not saved?",
            other = "Close with {n} files not saved?"
        ),
    };
    let body = tr!(
        safety,
        "What you changed is only in the editor tab. To save it, press Cancel and save there:"
    );
    let discard = trn!(
        safety,
        n = count,
        one = "Discard changes in {n} file",
        other = "Discard changes in {n} files"
    );
    (title, body.into(), String::new(), discard)
}

/// The two fields of one "another editor for some file types" row in Settings (issue #437).
pub(super) struct EditRuleRow {
    types: Entity<TextInput>,
    command: Entity<TextInput>,
    _subs: [gpui::Subscription; 2],
}

impl Workspace {
    /// Every file connection of the open tabs, once each.
    pub(super) fn all_file_conns(&self, cx: &App) -> Vec<Entity<FileConn>> {
        let all: Vec<usize> = (0..self.tabs.len()).collect();
        self.file_conns_of(&all, None, cx)
    }

    /// The file connections of `tabs` (or only of `pane`), once each.
    fn file_conns_of(
        &self,
        tabs: &[usize],
        pane: Option<&Entity<TerminalView>>,
        cx: &App,
    ) -> Vec<Entity<FileConn>> {
        let mut out: Vec<Entity<FileConn>> = Vec::new();
        for &i in tabs {
            let found: Vec<Entity<FileConn>> = match self.tabs.get(i) {
                Some(Tab::Terminal(t)) => t
                    .panes
                    .iter()
                    .filter(|p| pane.is_none_or(|v| &p.view == v))
                    .flat_map(|p| conns_in(p, cx))
                    .collect(),
                Some(Tab::Commander(v)) if pane.is_none() => vec![v.read(cx).connection().clone()],
                Some(Tab::Editor(v)) if pane.is_none() => {
                    v.read(cx).connection().cloned().into_iter().collect()
                }
                _ => Vec::new(),
            };
            for c in found {
                if !out.contains(&c) {
                    out.push(c);
                }
            }
        }
        out
    }

    /// The connections a close of `tabs` (or of `pane`) ends: those no other open tab or pane still uses.
    fn file_conns_closing(
        &self,
        tabs: &[usize],
        pane: Option<&Entity<TerminalView>>,
        cx: &App,
    ) -> Vec<Entity<FileConn>> {
        let closing = self.file_conns_of(tabs, pane, cx);
        let others: Vec<Entity<FileConn>> = (0..self.tabs.len())
            .flat_map(|i| -> Vec<Entity<FileConn>> {
                match self.tabs.get(i) {
                    Some(Tab::Terminal(t)) => t
                        .panes
                        .iter()
                        .filter(|p| match pane {
                            Some(v) => &p.view != v,
                            None => !tabs.contains(&i),
                        })
                        .flat_map(|p| conns_in(p, cx))
                        .collect(),
                    Some(Tab::Commander(v)) if pane.is_some() || !tabs.contains(&i) => {
                        vec![v.read(cx).connection().clone()]
                    }
                    Some(Tab::Editor(v)) if pane.is_some() || !tabs.contains(&i) => {
                        v.read(cx).connection().cloned().into_iter().collect()
                    }
                    _ => Vec::new(),
                }
            })
            .collect();
        closing
            .into_iter()
            .filter(|c| !others.contains(c))
            .collect()
    }

    /// Transfers and file operations that closing `tabs` (only the pane `pane` of one) would cut off.
    pub(super) fn closing_work(
        &self,
        tabs: &[usize],
        pane: Option<&Entity<TerminalView>>,
        cx: &App,
    ) -> crate::close_sheet::Sharing {
        let mut work = crate::close_sheet::Sharing::default();
        // What a file server hands out right now (SRV-001).
        for i in tabs.iter().filter(|_| pane.is_none()) {
            if let Some(Tab::NetTools(v)) = self.tabs.get(*i) {
                work.transfers += v.read(cx).handing_out(cx);
                work.messages += v.read(cx).unsaved(cx);
            }
        }
        // The terminal panes on connection `c` that close, or that stay.
        let on = |c: &Entity<FileConn>, closes: bool| -> Vec<&Pane> {
            let mut out = Vec::new();
            for (i, t) in self.tabs.iter().enumerate() {
                let Tab::Terminal(t) = t else { continue };
                let goes = |p: &Pane| tabs.contains(&i) && pane.is_none_or(|v| &p.view == v);
                let here = t.panes.iter().filter(|p| conns_in(p, cx).contains(c));
                out.extend(here.filter(|p| goes(p) == closes));
            }
            out
        };
        for c in self.file_conns_of(tabs, pane, cx) {
            // A pane that stays keeps the connection; a Commander tab over it doesn't.
            if !on(&c, false).is_empty() {
                continue;
            }
            if on(&c, true).iter().any(|p| !p.view.read(cx).exited()) {
                let stays = |i: &usize| pane.is_some() || !tabs.contains(i);
                for (_, t) in self.tabs.iter().enumerate().filter(|(i, _)| stays(i)) {
                    if let Tab::Commander(v) = t
                        && v.read(cx).uses(&c)
                    {
                        work.commanders.push(v.read(cx).title());
                    }
                }
            }
            // Copies into other servers that read from this one (SFTP-112).
            work.transfers += (self.all_file_conns(cx).iter())
                .map(|o| o.read(cx).reads_from(c.entity_id()))
                .sum::<usize>();
            // A files-only tab's own connection is counted by itself (`files_work_of`): other words say what becomes of it.
            let owned = self.tabs.iter().any(|t| {
                matches!(t, Tab::Commander(v) if v.read(cx).owns_connection() && v.read(cx).connection() == &c)
            });
            if owned {
                continue;
            }
            let c = c.read(cx);
            // An upload that waits for "replace it in place?" is not among the active ones.
            let transfers = c.transfers.active.len() + c.in_place.len();
            let operations = c.ops_in_flight();
            work.transfers += transfers;
            work.operations += operations;
            if c.is_prod() && transfers + operations > 0 {
                work.prod.push(c.label.clone());
            }
        }
        work
    }

    /// The user left `view`'s session at `left`, and its Files need the tab: something is still copied, or stopped or
    /// ended since then (the connection can go before the terminal says so); an interrupted download waits for Retry; a
    /// file is open in a local editor.
    pub(super) fn files_need(
        &self,
        view: &Entity<TerminalView>,
        left: std::time::Instant,
        cx: &App,
    ) -> bool {
        let Some(ti) = self.tab_of_view(view) else {
            return false;
        };
        !self.closing_work(&[ti], Some(view), cx).is_empty()
            || self.file_conns_of(&[ti], Some(view), cx).iter().any(|c| {
                let c = c.read(cx);
                c.transfers.last_end.is_some_and(|at| at >= left)
                    || !c.edits.items.is_empty()
                    || c.keeps_downloads()
            })
    }

    /// Before a quit, a tab close or a pane close: when the connections it ends hold changed copies, the card asks
    /// and this returns `true` (the caller stops; the card goes on with `then`). After the card's own "keep" or
    /// "discard" the same request runs again and passes.
    pub(super) fn edits_guard(
        &mut self,
        then: GuardThen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let passed = std::mem::take(&mut self.edits_guard_passed);
        if self.edits_guard.is_some() || self.texts_guard(&then, window, cx) {
            return true;
        }
        if passed {
            return false;
        }
        let conns = match &then {
            GuardThen::Quit { .. } => self.all_file_conns(cx),
            GuardThen::Close(keys) => {
                let tabs = self.indices_of(keys);
                self.file_conns_closing(&tabs, None, cx)
            }
            GuardThen::Pane(v) => {
                let ti = self.tabs.iter().position(
                    |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == v)),
                );
                match ti {
                    Some(ti) => self.file_conns_closing(&[ti], Some(v), cx),
                    None => Vec::new(),
                }
            }
            GuardThen::Restart(_) => Vec::new(),
        };
        let mut lines = Vec::new();
        let mut count = 0;
        let (mut prod, mut as_root) = (false, 0);
        for c in &conns {
            c.update(cx, |c, _| {
                let n = c.edits.dirty_now();
                if n == 0 {
                    return;
                }
                count += n;
                prod |= c.is_prod();
                as_root += if c.is_root() { n } else { 0 };
                for t in c.edits.items.iter().filter(|t| t.dirty()) {
                    let v = t.view();
                    lines.push(tr!(
                        "{name}: {path} on {host}",
                        name = crate::file_list::display_name(&v.name),
                        path = crate::file_list::display_name(&v.path),
                        host = c.label
                    ));
                }
            });
        }
        if count == 0 {
            return false;
        }
        self.edits_guard = Some(EditsGuard {
            win: self.strips[self.strip_in(window)].win,
            conns,
            then,
            lines,
            count,
            texts: Vec::new(),
            prod,
            as_root,
            selected: 0,
            armed: false,
            focus: cx.focus_handle(),
        });
        self.guard_opens(window, cx);
        true
    }

    pub(super) fn unsaved_texts(&self, cx: &App) -> usize {
        let unsaved = |t: &&Tab| matches!(t, Tab::Editor(v) if v.read(cx).unsaved());
        self.tabs.iter().filter(unsaved).count()
    }

    fn guard_opens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(g) = &self.edits_guard {
            window.focus(&g.focus, cx);
        }
        self.menu = None;
        cx.notify();
    }

    /// The same for unsaved texts of the editor tabs that would close. They come first, on a card of their own: what
    /// saves them is another place than for copies.
    pub(super) fn texts_guard(
        &mut self,
        then: &GuardThen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (then, tabs) = match then {
            GuardThen::Quit { window_close } => (
                GuardThen::Quit {
                    window_close: *window_close,
                },
                (0..self.tabs.len()).collect(),
            ),
            GuardThen::Restart(what) => (GuardThen::Restart(*what), (0..self.tabs.len()).collect()),
            GuardThen::Close(keys) => (GuardThen::Close(keys.clone()), self.indices_of(keys)),
            // No editor is in a pane.
            GuardThen::Pane(_) => return false,
        };
        let (mut texts, mut lines, mut prod) = (Vec::new(), Vec::new(), false);
        for i in tabs {
            let Tab::Editor(v) = &self.tabs[i] else {
                continue;
            };
            let Some(text) = v.update(cx, |v, cx| v.unsaved_text(cx)) else {
                continue;
            };
            let text = (self.tabs[i].key(), text);
            if !self.texts_dropped.contains(&text) {
                let v = v.read(cx);
                texts.push(text);
                lines.push(v.named(cx));
                prod |= v.is_prod(cx);
            }
        }
        if texts.is_empty() {
            return false;
        }
        self.edits_guard = Some(EditsGuard {
            win: self.strips[self.strip_in(window)].win,
            conns: Vec::new(),
            then,
            lines,
            count: texts.len(),
            texts,
            prod,
            as_root: 0,
            selected: 0,
            armed: false,
            focus: cx.focus_handle(),
        });
        self.guard_opens(window, cx);
        true
    }

    fn edits_guard_press(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.edits_guard.as_mut() else {
            return;
        };
        if i == 1 && !g.keeps() {
            return;
        }
        if i == 0 {
            self.edits_guard = None;
            self.texts_dropped.clear();
            self.activate(self.active_in(window), window, cx);
            cx.notify();
            return;
        }
        if g.deletes(i) && g.prod && !(g.armed && g.selected == i) {
            g.armed = true;
            g.selected = i;
            cx.notify();
            return;
        }
        let Some(g) = self.edits_guard.take() else {
            return;
        };
        for c in &g.conns {
            c.update(cx, |c, cx| {
                if i == 2 || c.is_root() {
                    c.edits.discard_dirty();
                    cx.notify();
                }
            });
        }
        // A card about texts agrees to those only: the copies are asked about next.
        self.edits_guard_passed = g.texts.is_empty();
        self.texts_dropped.extend(g.texts);
        match g.then {
            GuardThen::Quit { window_close } => self.quit_goes_on(window_close, window, cx),
            GuardThen::Close(keys) => {
                let tabs = self.indices_of(&keys);
                self.request_close(tabs, window, cx);
            }
            GuardThen::Pane(v) => self.request_close_pane(v, window, cx),
            GuardThen::Restart(what) => self.restart_now(what, window, cx),
        }
        self.edits_guard_passed = false;
        if self.edits_guard.is_none() {
            self.texts_dropped.clear();
        }
        cx.notify();
    }

    /// The window became active: a look at every edited copy (R1 Q3). Nothing moves: no panel opens, no focus.
    pub(super) fn check_all_edits(&mut self, cx: &mut Context<Self>) {
        for c in self.all_file_conns(cx) {
            c.update(cx, |c, cx| c.check_edits(cx));
        }
    }

    /// The end of the run: parts of interrupted downloads and clean copies go, changed ones stay for the next start (the card already asked).
    pub(super) fn close_all_edits(&mut self, cx: &mut Context<Self>) {
        for c in self.all_file_conns(cx) {
            c.update(cx, |c, _| {
                c.edits.close_all();
                c.drop_kept();
            });
        }
    }

    /// The pane whose Files panel is in strip `s`'s dock: the one in front, unless Files as root is on in another pane of
    /// the tab. That one then stays in the dock until it ends, so its mark and End are on screen wherever the keyboard
    /// goes (SFTP-101, check P1).
    pub(super) fn dock_pane(&self, s: usize, cx: &App) -> Option<&Pane> {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            return None;
        };
        let root = |p: &&Pane| p.files.as_ref().is_some_and(|f| f.read(cx).root_is_on(cx));
        let front = t.pane();
        Some(match root(&front) {
            true => front,
            false => t.panes.iter().find(root).unwrap_or(front),
        })
    }

    /// Files as root is on in strip `s`'s dock.
    pub(super) fn root_in_front(&self, s: usize, cx: &App) -> bool {
        (self.dock_pane(s, cx))
            .and_then(|p| p.files.as_ref())
            .is_some_and(|f| f.read(cx).root_is_on(cx))
    }

    /// Something about Files as root changed in `panel`, of the pane showing `view`: the pane hears whether sudo is
    /// being asked, and a copy that is still there when the connection goes is named, whatever closed it (R2 S4).
    pub(super) fn root_changed(
        &mut self,
        view: &gpui::WeakEntity<TerminalView>,
        panel: &Entity<FilesPanel>,
        seen: &mut Option<gpui::EntityId>,
        cx: &mut Context<Self>,
    ) {
        let (asked, conn) = {
            let p = panel.read(cx);
            (p.sudo_asked(cx), p.root_conn(cx))
        };
        let _ = view.update(cx, |v, cx| v.set_sudo_asked(asked, cx));
        if let Some(conn) = conn.filter(|c| Some(c.entity_id()) != *seen) {
            *seen = Some(conn.entity_id());
            cx.observe_release(&conn, |ws, c: &mut FileConn, cx| {
                c.edits.close_all();
                let left = c.edits.stuck();
                if !left.is_empty() {
                    let names: Vec<String> = (left.iter())
                        .map(|n| crate::file_list::display_name(n).into_owned())
                        .collect();
                    ws.banner = Some(tr!(
                        safety,
                        "Copies of files opened as root couldn't be deleted from this computer, because another program has them open: {names}. MyXterm deletes them at its next start.",
                        names = names.join(", ")
                    ));
                    cx.notify();
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// The Files dock was hidden in strip `s`: Files as root ends in its pane and in every other pane that isn't on
    /// screen in another window (R2 N3).
    fn end_hidden_root(&mut self, s: usize, cx: &mut Context<Self>) {
        let on_screen: Vec<gpui::EntityId> = (0..self.strips.len())
            .filter(|o| *o != s)
            .filter_map(|o| match self.tabs.get(self.active_of(o)) {
                Some(Tab::Terminal(t)) => Some(t.pane().view.entity_id()),
                _ => None,
            })
            .collect();
        let hidden: Vec<Entity<FilesPanel>> = (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .filter(|p| !on_screen.contains(&p.view.entity_id()))
            .filter_map(|p| p.files.clone())
            .collect();
        for files in hidden {
            files.update(cx, |p, cx| {
                if p.root_is_on(cx) {
                    p.root_end(
                        tr!("Files as root ended: the Files panel was hidden.").into(),
                        cx,
                    );
                }
            });
        }
    }

    /// Shows or hides the Files dock. Hidden, it can't show its mark, so Files as root ends with it (SFTP-101).
    pub(super) fn toggle_files(&mut self, s: usize, cx: &mut Context<Self>) {
        let open = !self.dock_visible(s, cx);
        let auto = self.active_files_auto(s);
        let ti = self.active_of(s);
        match self.tabs.get_mut(ti) {
            // Auto mode: the choice belongs to this pane, and it is remembered for the panes without a
            // choice of their own, in every tab and after a restart (issue #212 item 5): closed by hand,
            // the dock stops opening by itself until the user opens it again.
            Some(Tab::Terminal(t)) if auto => {
                t.pane_mut().dock = Some(open);
                if self.files_hidden == open {
                    self.files_hidden = !open;
                    self.save_settings();
                }
            }
            _ => self.files_open = open,
        }
        if open {
            self.ensure_files(s, cx);
        }
        cx.notify();
        if !open {
            // Of all windows: without a choice of its own a tab there follows this one.
            self.panel_closes(self.strips.iter().map(|x| x.win).collect());
            self.end_hidden_root(s, cx);
        }
    }

    /// The palette's "Files as root (sudo)": opens the Files panel with the card that asks, or ends the mode.
    pub(super) fn files_as_root(&mut self, s: usize, cx: &mut Context<Self>) {
        if !matches!(self.tabs.get(self.active_of(s)), Some(Tab::Terminal(t))
            if matches!(t.pane().view.read(cx).identity(), Identity::Ssh(_)))
        {
            self.banner = Some(tr!("Files as root works in an SSH tab.").into());
            return cx.notify();
        }
        if !self.dock_visible(s, cx) {
            self.toggle_files(s, cx);
        }
        self.ensure_files(s, cx);
        let panel = self.dock_pane(s, cx).and_then(|p| p.files.clone());
        if let Some(p) = panel {
            p.update(cx, |p, cx| {
                if p.root_is_on(cx) {
                    p.root_end(tr!("Files as root ended.").into(), cx)
                } else {
                    p.ask_root(cx)
                }
            });
        }
    }

    /// The palette's "Edit in local editor": the file selected in the active tab's Files panel.
    pub(super) fn edit_in_local_editor(&mut self, s: usize, cx: &mut Context<Self>) {
        let panel = self.dock_pane(s, cx).and_then(|p| p.files.clone());
        match panel {
            Some(p) => FilesPanel::shown(&p, cx).update(cx, |p, cx| p.edit_selected(cx)),
            None => {
                self.banner = Some(
                    tr!("Edit in local editor works on the file selected in the Files panel of an SSH tab: open Files and select a file.")
                        .into(),
                );
                cx.notify();
            }
        }
    }

    /// The command box's "Edit selected file in a tab".
    pub(super) fn edit_in_tab(&mut self, s: usize, cx: &mut Context<Self>) {
        let panel = self.dock_pane(s, cx).and_then(|p| p.files.clone());
        match panel {
            Some(p) => FilesPanel::shown(&p, cx).update(cx, |p, cx| p.edit_in_tab(cx)),
            None => {
                self.banner = Some(
                    tr!("Select a file in the Files panel of an SSH tab first: it opens in a tab of its own.")
                        .into(),
                );
                cx.notify();
            }
        }
    }

    /// The palette's "Look at the selected file" (F3 in Files).
    pub(super) fn preview_file(&mut self, s: usize, cx: &mut Context<Self>) {
        let panel = self.dock_pane(s, cx).and_then(|p| p.files.clone());
        match panel {
            Some(p) => FilesPanel::shown(&p, cx).update(cx, |p, cx| p.preview_selected(cx)),
            None => {
                self.banner = Some(
                    tr!("Select a file in the Files panel of an SSH tab first: it opens in a tab of its own.")
                        .into(),
                );
                cx.notify();
            }
        }
    }

    /// Holds the file transfers of the tab in front, or lets them go on (the same as Pause in its transfer list).
    pub(super) fn pause_transfers(&mut self, s: usize, cx: &mut Context<Self>) {
        let conn = match self.tabs.get(self.active_of(s)) {
            Some(Tab::Terminal(t)) => t.pane().conn.clone(),
            Some(Tab::Commander(v)) => Some(v.read(cx).connection().clone()),
            _ => None,
        };
        match conn {
            Some(c) if c.read(cx).takes_transfers() => c.update(cx, |c, cx| c.toggle_paused(cx)),
            _ => {
                self.banner =
                    Some(tr!("No file transfers here: open Files in an SSH tab first.").into());
                cx.notify();
            }
        }
    }

    // ---- Settings › Files › Edit with (the row lives in settings_page.rs) ----

    pub(super) fn ensure_edit_with_input(&mut self, cx: &mut Context<Self>) {
        if self.edit_with_input.is_some() {
            return;
        }
        let placeholder = crate::platform::key(
            tr!("Empty: open -t (the default text editor)"),
            if crate::platform::IS_WINDOWS {
                tr!("Empty: Notepad")
            } else {
                tr!("Empty: the plain-text editor")
            },
        );
        let input = cx.new(|cx| {
            TextInput::new(placeholder, &crate::edit_copy::edit_with(), cx)
                .mono()
                .first_line_paste()
                .max_len(1024)
        });
        self._subs.push(cx.subscribe(
            &input,
            |ws, input, _: &crate::text_input::InputEvent, cx| {
                crate::edit_copy::set_edit_with(&input.read(cx).text());
                ws.save_settings();
                cx.notify();
            },
        ));
        self.edit_with_input = Some(input);
        self.edit_rules = crate::edit_copy::edit_rules()
            .iter()
            .map(|r| Self::edit_rule_row(&r.types, &r.command, cx))
            .collect();
    }

    /// One "another editor for some file types" row (issue #437); typing in it saves the rules.
    fn edit_rule_row(types: &str, command: &str, cx: &mut Context<Self>) -> EditRuleRow {
        let types = cx.new(|cx| {
            TextInput::new("yaml, yml", types, cx) // l10n: not-ui file name endings
                .mono()
                .first_line_paste()
                .max_len(200)
        });
        let command = cx.new(|cx| {
            TextInput::new(tr!("Editor command"), command, cx)
                .mono()
                .first_line_paste()
                .max_len(1024)
        });
        let subs = [&types, &command].map(|i| {
            cx.subscribe(i, |ws, _, _: &crate::text_input::InputEvent, cx| {
                ws.edit_rules_changed(cx)
            })
        });
        EditRuleRow {
            types,
            command,
            _subs: subs,
        }
    }

    /// Takes the rows as they are typed and saves them.
    fn edit_rules_changed(&mut self, cx: &mut Context<Self>) {
        let lines: Vec<String> = self
            .edit_rules
            .iter()
            .filter_map(|r| {
                crate::edit_copy::edit_rule_line(
                    &r.types.read(cx).text(),
                    &r.command.read(cx).text(),
                )
            })
            .collect();
        crate::edit_copy::set_edit_rules(&lines);
        self.save_settings();
        cx.notify();
    }

    fn edit_rule_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_rules.len() >= crate::edit_copy::MAX_EDIT_RULES {
            return;
        }
        let row = Self::edit_rule_row("", "", cx);
        window.focus(&row.types.focus_handle(cx), cx);
        self.edit_rules.push(row);
        cx.notify();
    }

    pub(super) fn reset_edit_with(&mut self, value: &str, cx: &mut Context<Self>) {
        crate::edit_copy::set_edit_with(value);
        if let Some(i) = self.edit_with_input.clone() {
            i.update(cx, |i, cx| i.set_text(value, cx));
        }
        self.edit_rules.clear();
        crate::edit_copy::set_edit_rules(&[]);
    }

    // ---- Settings › Files › Download folder (issue #337; the row lives in settings_page.rs) ----

    /// The folder field. Only text that passes [`crate::downloads::check_folder`] (or empty) is used and saved; while
    /// the text doesn't, the last good folder stays and the row says why.
    pub(super) fn ensure_download_folder_input(&mut self, cx: &mut Context<Self>) {
        if self.download_folder_input.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            TextInput::new(
                tr!("Empty: your Downloads folder"),
                &crate::downloads::folder(),
                cx,
            )
            .mono()
            .first_line_paste()
            .max_len(1024)
        });
        self._subs.push(cx.subscribe(
            &input,
            |ws, input, _: &crate::text_input::InputEvent, cx| {
                let text = input.read(cx).text();
                if crate::downloads::check_folder(&text, &|p| p.is_dir()).is_ok() {
                    crate::downloads::set_folder(&text);
                    ws.save_settings();
                }
                cx.notify();
            },
        ));
        self.download_folder_input = Some(input);
    }

    pub(super) fn reset_download_folder(&mut self, value: &str, cx: &mut Context<Self>) {
        crate::downloads::set_folder(value);
        if let Some(i) = self.download_folder_input.clone() {
            i.update(cx, |i, cx| i.set_text(value, cx));
        }
    }

    /// "Choose…": the system folder picker fills the field (and so the setting).
    fn choose_download_folder(&mut self, cx: &mut Context<Self>) {
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(tr!(ctx = "file dialog", "Use this folder").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && !paths.is_empty()
            {
                let dir = paths.swap_remove(0).display().to_string();
                let _ = this.update(cx, |ws, cx| {
                    if let Some(i) = ws.download_folder_input.clone() {
                        // The field's change event checks and saves it, as typing does.
                        i.update(cx, |i, cx| i.set_text(&dir, cx));
                    }
                    if crate::downloads::check_folder(&dir, &|p| p.is_dir()).is_ok() {
                        crate::downloads::set_folder(&dir);
                        ws.save_settings();
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The field with "Choose…", and below it why the typed folder isn't used. Locked by policy: the folder as text.
    pub(super) fn download_folder_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let saved = crate::downloads::folder();
        if !enabled {
            return div()
                .w(px(300.0))
                .max_w_full()
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT_SECONDARY))
                .child(super::settings_page::setting_value(
                    "download_folder",
                    if saved.is_empty() {
                        tr!("Your Downloads folder").to_string()
                    } else {
                        saved
                    },
                ))
                .into_any_element();
        }
        let typed = self
            .download_folder_input
            .as_ref()
            .map(|i| i.read(cx).text())
            .unwrap_or_default();
        let error = crate::downloads::check_folder(&typed, &|p| p.is_dir())
            .err()
            .map(|why| {
                if saved.is_empty() {
                    tr!(
                        "Not used: {why}. Downloads go to your Downloads folder.",
                        why = why
                    )
                } else {
                    tr!(
                        "Not used: {why}. Still using {saved}.",
                        why = why,
                        saved = saved
                    )
                }
            });
        div()
            .w(px(300.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .children(self.download_folder_input.clone()),
                    )
                    .child(
                        crate::workspace::focusable_flat(div().id("choose-download-folder"))
                            .role(gpui::Role::Button)
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(size::R_SM))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .child(tr!(ctx = "folder picker button", "Choose\u{2026}"))
                            .on_click(cx.listener(|ws, _, _, cx| ws.choose_download_folder(cx))),
                    ),
            )
            .when_some(error, |d, e| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::ERROR))
                        .child(super::settings_page::setting_value("download_folder", e)),
                )
            })
            .into_any_element()
    }

    /// The field, and below it why the command can't be used (checked as it would run; nothing is started). Then the
    /// editors for some file types, each with the same check.
    pub(super) fn edit_with_control(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let check = |command: &str| {
            crate::platform::editor_argv(
                command,
                std::path::Path::new("example.txt"),
                crate::platform::EditorOs::current(),
                Some("text-editor.desktop"),
            )
            .err()
        };
        let error = check(&crate::edit_copy::edit_with());
        let error_line = |e: String| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::ERROR))
                .child(e)
        };
        let rules = self.edit_rules.iter().enumerate().map(|(i, r)| {
            let remove = tr!("Remove this editor");
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().w(px(96.0)).flex_none().child(r.types.clone()))
                        .child(div().flex_1().min_w_0().child(r.command.clone()))
                        .child(
                            Self::button_kind(("edit-rule-del", i), "close", "", ButtonKind::Ghost)
                                .aria_label(remove)
                                .tooltip(crate::files_panel::tip(remove, &[]))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    if i < ws.edit_rules.len() {
                                        ws.edit_rules.remove(i);
                                        ws.edit_rules_changed(cx);
                                    }
                                })),
                        ),
                )
                .children(check(&r.command.read(cx).text()).map(error_line))
        });
        let rules: Vec<_> = rules.collect();
        div()
            .w(px(300.0))
            .flex()
            .flex_col()
            .gap_1()
            .children(self.edit_with_input.clone())
            .children(error.map(error_line))
            .when(!rules.is_empty(), |d| {
                d.child(
                    div()
                        .pt_1()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(super::settings_page::setting_value(
                            "files_edit_with",
                            tr!("Another editor for these file types:"),
                        )),
                )
            })
            .children(rules)
            .when(
                self.edit_rules.len() < crate::edit_copy::MAX_EDIT_RULES,
                |d| {
                    d.child(
                        div().flex().child(
                            Self::button_kind(
                                "edit-rule-add",
                                "plus",
                                tr!("Editor for a file type"),
                                ButtonKind::Ghost,
                            )
                            .on_click(
                                cx.listener(|ws, _, window, cx| ws.edit_rule_add(window, cx)),
                            ),
                        ),
                    )
                },
            )
            .into_any_element()
    }

    /// Whether the open card was asked in window `win`.
    pub(super) fn edits_guard_in(&self, win: super::strips::WinId) -> bool {
        self.edits_guard.as_ref().is_some_and(|g| g.win == win)
    }

    /// The card, in window `win` only (the one it was asked in).
    pub(super) fn edits_guard_box(
        &self,
        win: super::strips::WinId,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let g = self.edits_guard.as_ref().filter(|g| g.win == win)?;
        let ends = match g.then {
            GuardThen::Quit {
                window_close: false,
            } => Ends::App,
            GuardThen::Restart(_) => Ends::Restarts,
            _ => Ends::Tabs,
        };
        let m = myxterm_l10n::modal(|| {
            let (title, body, keep, discard) = match g.texts.is_empty() {
                true => guard_text(ends != Ends::Tabs, g.count),
                false => text_guard_text(ends, g.count),
            };
            let again = |i: usize, label: String| {
                if g.armed && g.selected == i {
                    tr!(safety, "Press again: {discard}", discard = label)
                } else {
                    label
                }
            };
            let (keep, discard) = (again(1, keep), again(2, discard));
            (title, body, keep, discard)
        });
        let (title, body, keep, discard) = m.text;
        let original = m.original;
        let more = g.lines.len().saturating_sub(MAX_LINES);
        let ring = |mut d: gpui::Stateful<gpui::Div>, on: bool| {
            let ring = theme::focus_ring_for(&mut d);
            if on { d.shadow(ring) } else { d }
        };
        let say = |at: usize, text: String| crate::select_text::select_text("edits", at, text);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::scrim())
                .occlude()
                .child(
                    div()
                        .id("edits-guard")
                        .debug_selector(|| "edits-guard".into())
                        .track_focus(&g.focus)
                        .on_action(cx.listener(|ws, _: &FocusNextControl, _, cx| {
                            if let Some(g) = ws.edits_guard.as_mut() {
                                g.step(1);
                            }
                            cx.notify();
                        }))
                        .on_action(cx.listener(|ws, _: &FocusPrevControl, _, cx| {
                            if let Some(g) = ws.edits_guard.as_mut() {
                                g.step(g.buttons().len() - 1);
                            }
                            cx.notify();
                        }))
                        .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                            let Some(g) = ws.edits_guard.as_mut() else {
                                return;
                            };
                            match ev.keystroke.key.as_str() {
                                "escape" => ws.edits_guard_press(0, window, cx),
                                "tab" | "right" if !ev.keystroke.modifiers.shift => {
                                    g.step(1);
                                }
                                "tab" | "left" => {
                                    g.step(g.buttons().len() - 1);
                                }
                                "enter" | "space" => {
                                    let i = g.selected;
                                    ws.edits_guard_press(i, window, cx);
                                }
                                _ => {
                                    let view = cx.entity_id();
                                    if !crate::select_text::box_key(view, "edits", ev, window, cx) {
                                        return;
                                    }
                                }
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .w(px(500.0))
                        .max_w(gpui::relative(0.92))
                        .p_4()
                        .bg(c(color::SURFACE))
                        .border_1()
                        .border_color(c(if g.prod {
                            color::PROD
                        } else {
                            color::SEPARATOR_STRONG
                        }))
                        .rounded(px(size::R_XL))
                        .shadow(theme::elevation(3))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .when(g.prod, |d| d.child(env_plate("prod", true)))
                                .child(say(0, title)),
                        )
                        .child(div().text_color(c(color::TEXT_SECONDARY)).child(say(1, body)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT))
                                .children(
                                    g.lines
                                        .iter()
                                        .take(MAX_LINES)
                                        .enumerate()
                                        .map(|(i, l)| say(2 + i, l.clone())),
                                )
                                .when(more > 0, |d| d.child(tr!("and {more} more", more = more))),
                        )
                        .child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_SECONDARY))
                                .when(g.as_root > 0, |d| {
                                    d.child(div().child(trn!(
                                        safety,
                                        n = g.as_root,
                                        one = "{n} of them was opened as root and is deleted either way: copies of such files are never kept. To save it, press Cancel and upload it first.",
                                        other = "{n} of them were opened as root and are deleted either way: copies of such files are never kept. To save them, press Cancel and upload them first."
                                    )))
                                })
                                .when(g.keeps(), |d| {
                                    d.child(tr!(
                                        "Kept copies are listed in Files at the next start (Show in folder / Discard); they can't be uploaded from there."
                                    ))
                                }),
                        )
                        .when_some(original, |d, (otitle, obody, okeep, odiscard)| {
                            d.child(crate::lang::original_block(
                                Some(otitle),
                                vec![
                                    obody,
                                    match okeep.is_empty() {
                                        true => odiscard,
                                        false => format!("{okeep} · {odiscard}"),
                                    },
                                ],
                            ))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .items_center()
                                .gap_3()
                                .child(
                                    ring(Self::button("edits-guard-cancel", "close", tr!(button, ctx = "unsaved edits", "Cancel"), false), g.selected == 0)
                                        .on_click(cx.listener(|ws, _, window, cx| {
                                            ws.edits_guard_press(0, window, cx)
                                        })),
                                )
                                .children(g.keeps().then(|| {
                                    ring(
                                        Self::button_kind("edits-guard-keep", "file", keep, ButtonKind::Secondary),
                                        g.selected == 1,
                                    )
                                    .when(g.armed && g.selected == 1, |d| {
                                        d.bg(c(color::PROD)).text_color(c(color::ON_FILL))
                                    })
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.edits_guard_press(1, window, cx)
                                    }))
                                }))
                                .child(
                                    ring(
                                        Self::button_kind("edits-guard-discard", "trash", discard, ButtonKind::Danger),
                                        g.selected == 2,
                                    )
                                    .when(g.armed && g.selected == 2, |d| {
                                        d.bg(c(color::PROD)).text_color(c(color::ON_FILL))
                                    })
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.edits_guard_press(2, window, cx)
                                    })),
                                ),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::guard_text;

    #[test]
    fn the_close_card_names_the_count_and_never_uploads() {
        let (title, body, keep, discard) = guard_text(true, 3);
        assert_eq!(title, "Quit with 3 edited files not uploaded?");
        assert!(body.contains("copies on this computer"), "{body}");
        assert_eq!(keep, "Quit and keep the copies");
        assert_eq!(discard, "Discard 3 copies");
        let (title, _, keep, discard) = guard_text(false, 1);
        assert_eq!(title, "Close with 1 edited file not uploaded?");
        assert_eq!(keep, "Close and keep the copies");
        assert_eq!(discard, "Discard 1 copy");
        for t in [title, keep, discard] {
            assert!(!t.contains("Upload"), "{t}");
        }
    }

    /// SFTP-101 (R2 S4): the end of a pane deletes its copies of files opened as root, so every way to close one asks
    /// first ([`super::Workspace::edits_guard`]). A new caller of these has to ask too, and is then added here.
    #[test]
    fn every_way_to_close_a_pane_asks_about_changed_copies() {
        let code = |src: &str| -> String {
            let src = src.split("#[cfg(test)]\nmod ").next().unwrap_or(src);
            (src.lines().filter(|l| !l.trim_start().starts_with("//")))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let ws = code(include_str!("workspace.rs"));
        let arm = ws
            .split("TerminalEvent::CloseRequested => {")
            .nth(1)
            .and_then(|s| s.split("close_pane_of").next())
            .expect("the ended session's Close");
        assert!(arm.contains("edits_guard("), "{arm}");
        let all = [
            ("workspace.rs", ws),
            ("tab_window.rs", code(include_str!("tab_window.rs"))),
            ("tab_menu_view.rs", code(include_str!("tab_menu_view.rs"))),
            ("pane_split.rs", code(include_str!("pane_split.rs"))),
            ("pane_move.rs", code(include_str!("pane_move.rs"))),
            (
                "workspaces_view.rs",
                code(include_str!("workspaces_view.rs")),
            ),
        ];
        let calls = |what: &str| -> Vec<(&str, usize)> {
            (all.iter())
                .map(|(name, src)| (*name, src.matches(what).count()))
                .filter(|(_, n)| *n > 0)
                .collect()
        };
        // request_close and the close sheet after it; the sheet's pane; a tab that isn't connected has no copies.
        assert_eq!(
            calls("self.close_now("),
            [
                ("workspace.rs", 1),
                ("tab_menu_view.rs", 1),
                ("workspaces_view.rs", 1)
            ]
        );
        // CloseRequested; the sheet's pane; request_close_pane.
        assert_eq!(
            calls(".close_pane_of("),
            [
                ("workspace.rs", 1),
                ("tab_menu_view.rs", 1),
                ("pane_split.rs", 1)
            ]
        );
        assert_eq!(calls("self.close("), [("workspace.rs", 1)], "close_pane_of");
        // The rest moves a pane or a tab: nothing ends.
        assert_eq!(
            calls("self.remove_tab("),
            [
                ("workspace.rs", 2),
                ("tab_window.rs", 2),
                ("pane_move.rs", 2),
                ("workspaces_view.rs", 1)
            ]
        );
    }
}
