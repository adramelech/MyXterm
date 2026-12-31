//! Panel sets (APP-010): which panels and bars are open, for a kind of work, with one choice. Five come with MyXterm and
//! the user keeps their own. A set opens and closes panels and nothing else: tabs, panes with their sizes, connections
//! and what terminals showed stay as they are, and so does the focus view (APP-003).

use super::list_sheet::{Cell, Line, ListSheet, Press, Source};
use super::sidebar_history::Side;
use super::*;
use crate::app_settings::OwnPanels;

/// The user's own ones.
const MOST: usize = 20;
const NAME_CHARS: usize = 60;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Panels {
    /// The sidebar with the sessions.
    sessions: bool,
    /// What is open under them.
    side: Option<Side>,
    /// The Files panel. `None`: as each session has it.
    files: Option<bool>,
    /// The command bar stays.
    bar: bool,
    /// The host's figures in the status bar.
    figures: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ready {
    Focus,
    Workstation,
    Operations,
    Files,
    Investigation,
}

impl Ready {
    pub const ALL: [Ready; 5] = [
        Ready::Focus,
        Ready::Workstation,
        Ready::Operations,
        Ready::Files,
        Ready::Investigation,
    ];

    fn key(self) -> &'static str {
        match self {
            Ready::Focus => "focus",
            Ready::Workstation => "workstation",
            Ready::Operations => "operations",
            Ready::Files => "files",
            Ready::Investigation => "investigation",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Ready::Focus => tr!(ctx = "panel set", "Focus"),
            Ready::Workstation => tr!(ctx = "panel set", "Workstation"),
            Ready::Operations => tr!(ctx = "panel set", "Operations"),
            Ready::Files => tr!(ctx = "panel set", "File management"),
            Ready::Investigation => tr!(ctx = "panel set", "Investigation"),
        }
    }

    pub fn panels(self) -> Panels {
        let all = Panels {
            sessions: true,
            side: None,
            files: Some(false),
            bar: true,
            figures: true,
        };
        match self {
            Ready::Focus => Panels {
                sessions: false,
                bar: false,
                figures: false,
                ..all
            },
            Ready::Workstation => Panels { files: None, ..all },
            Ready::Operations => Panels {
                side: Some(Side::Monitor),
                ..all
            },
            Ready::Files => Panels {
                files: Some(true),
                ..all
            },
            Ready::Investigation => Panels {
                side: Some(Side::Commands),
                bar: false,
                ..all
            },
        }
    }
}

impl Panels {
    /// Whether these are the panels that are open `now`.
    fn are(self, now: Panels) -> bool {
        Panels {
            files: self.files.and(now.files),
            ..now
        } == self
    }

    fn words(self) -> String {
        let mut w: Vec<&str> = Vec::new();
        if self.sessions {
            w.push(tr!(ctx = "panel set", "Sessions"));
        }
        if let Some(side) = self.side {
            w.push(side.title());
        }
        match self.files {
            Some(true) => w.push(tr!(ctx = "panel set", "Files")),
            Some(false) => {}
            None => w.push(tr!("Files as each session has it")),
        }
        if self.bar {
            w.push(tr!(ctx = "panel set", "Command bar"));
        }
        if self.figures {
            w.push(tr!("Host figures in the status bar"));
        }
        if w.is_empty() {
            return tr!("Only the terminals").into();
        }
        w.join(", ")
    }

    fn own(self, name: String) -> OwnPanels {
        OwnPanels {
            name,
            sessions: self.sessions,
            side: self.side.map(|s| match s {
                Side::Commands => "commands".to_owned(),
                s => s.setting().to_owned(),
            }),
            files: self.files,
            bar: self.bar,
            figures: self.figures,
        }
    }

    fn of(o: &OwnPanels) -> Panels {
        Panels {
            sessions: o.sessions,
            // The panel is part of the sidebar.
            side: (o.side.as_deref().filter(|_| o.sessions)).map(Side::from_setting),
            files: o.files,
            bar: o.bar,
            figures: o.figures,
        }
    }
}

fn clean(name: &str) -> String {
    let words = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown = crate::file_list::display_name(&words).into_owned();
    shown.chars().take(NAME_CHARS).collect()
}

/// What a settings file may hold: named ones, each name once, no more than [`MOST`].
pub(super) fn checked(list: &[OwnPanels]) -> Vec<OwnPanels> {
    let mut out: Vec<OwnPanels> = Vec::new();
    for o in list {
        let name = clean(&o.name);
        if !name.is_empty() && out.len() < MOST && !out.iter().any(|x| same(&x.name, &name)) {
            out.push(OwnPanels { name, ..o.clone() });
        }
    }
    out
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

pub(super) struct Sets {
    own: Vec<OwnPanels>,
    now: Panels,
    typed: String,
}

type View = ListSheet<Sets>;

impl Sets {
    fn panels(&self, row: usize) -> Option<Panels> {
        match Ready::ALL.get(row) {
            Some(r) => Some(r.panels()),
            None => self.own.get(row - Ready::ALL.len()).map(Panels::of),
        }
    }

    fn name_is_taken(&self) -> bool {
        Ready::ALL.iter().any(|r| same(r.name(), &self.typed))
    }
}

impl Source for Sets {
    type Act = std::convert::Infallible;
    const ID: &'static str = "panel-sets"; // l10n: not-ui id

    fn title(&self) -> &'static str {
        tr!("Panel sets")
    }

    fn refresh(v: &mut View, cx: &mut Context<View>) {
        if let Some(ws) = v.ws.upgrade() {
            v.s.own = ws.read(cx).panel_sets.clone();
        }
    }

    fn typed(v: &mut View, cx: &mut Context<View>) {
        v.s.typed = clean(&v.search.read(cx).text());
    }

    fn lines(&self, _: &str) -> Vec<Line> {
        let row = |key: String, name: &str, p: Panels| {
            let on = p.are(self.now);
            let words = p.words();
            let mut whole = format!("{name}\n{words}");
            if on {
                whole = format!("{whole}\n{}", tr!("These panels are open now"));
            }
            Line {
                key,
                dot: Some((color::OK, on)),
                env: None,
                cells: vec![Cell::new(0.3, name), Cell::new(0.7, words)],
                whole,
            }
        };
        let ready = Ready::ALL.map(|r| row(format!("ready {}", r.key()), r.name(), r.panels()));
        let own = (self.own.iter()).map(|o| row(format!("own {}", o.name), &o.name, Panels::of(o)));
        ready.into_iter().chain(own).collect()
    }

    fn whose(&self, _: &App) -> (Option<String>, String) {
        (
            None,
            tr!("Opens and closes panels. Tabs, panes and connections stay as they are.").into(),
        )
    }

    fn of_row(&self, i: usize) -> Vec<Press> {
        use ButtonKind::{Primary, Secondary};
        let mut v = vec![Press::new("panels-use", tr!("Use these panels"), Primary)];
        if i >= Ready::ALL.len() {
            v.push(Press::new(
                "panels-remove",
                tr!(button, ctx = "panel sets", "Remove"),
                Secondary,
            ));
        }
        v
    }

    fn of_all(&self) -> Vec<Press> {
        if self.typed.is_empty() || self.name_is_taken() {
            return Vec::new();
        }
        let label = if self.own.iter().any(|o| same(&o.name, &self.typed)) {
            tr!(
                "Keep the open panels as \u{201c}{name}\u{201d} instead",
                name = self.typed
            )
        } else {
            tr!(
                "Keep the open panels as \u{201c}{name}\u{201d}",
                name = self.typed
            )
        };
        vec![Press::new("panels-keep", label, ButtonKind::Secondary)]
    }

    fn press(
        v: &mut View,
        id: &'static str,
        row: Option<usize>,
        _: &mut Window,
        cx: &mut Context<View>,
    ) {
        match id {
            "panels-use" => {
                if let Some(p) = row.and_then(|i| v.s.panels(i)) {
                    v.close_and(move |ws, window, cx| ws.use_panels(p, window, cx), cx);
                }
            }
            "panels-remove" => {
                let own = row.and_then(|i| i.checked_sub(Ready::ALL.len()));
                let Some(gone) = own.and_then(|i| v.s.own.get(i)).map(|o| o.name.clone()) else {
                    return;
                };
                v.said = Some((false, tr!("Removed \u{201c}{name}\u{201d}.", name = gone)));
                store(v, cx, |own| {
                    own.retain(|o| o.name != gone);
                    true
                });
            }
            "panels-keep" => {
                let new = v.s.now.own(v.s.typed.clone());
                let name = new.name.clone();
                let kept = store(v, cx, |own| {
                    match own.iter().position(|o| same(&o.name, &new.name)) {
                        Some(at) => own[at] = new,
                        None if own.len() >= MOST => return false,
                        None => own.push(new),
                    }
                    true
                });
                v.said = Some(match kept {
                    true => (false, tr!("Kept as \u{201c}{name}\u{201d}.", name = name)),
                    false => (
                        true,
                        tr!("There are {n} already. Remove one first.", n = MOST),
                    ),
                });
            }
            _ => {}
        }
    }

    fn notes(&self) -> Vec<(bool, String)> {
        let text = if self.typed.is_empty() {
            tr!("To keep the panels that are open now, type a name for them.")
        } else if self.name_is_taken() {
            tr!("This name is taken.")
        } else {
            return Vec::new();
        };
        vec![(false, text.into())]
    }

    fn back(_: &mut View, _: &mut Window, _: &mut Context<View>) -> bool {
        false
    }

    fn prod(&self, act: &Self::Act, _: &App) -> bool {
        match *act {}
    }

    fn go(_: &mut View, act: Self::Act, _: &mut Context<View>) {
        match act {}
    }
}

/// Changes the user's own sets in the settings, then in the sheet. `f` says whether there is a change.
fn store(
    v: &mut View,
    cx: &mut Context<View>,
    f: impl FnOnce(&mut Vec<OwnPanels>) -> bool,
) -> bool {
    let done = v.ws.update(cx, |ws, _| {
        let changed = f(&mut ws.panel_sets);
        if changed {
            ws.save_settings();
        }
        (changed, ws.panel_sets.clone())
    });
    let Ok((changed, own)) = done else {
        return false;
    };
    v.s.own = own;
    v.changed(cx);
    changed
}

impl Workspace {
    fn panels_now(&self, s: usize, cx: &App) -> Panels {
        Panels {
            sessions: self.sidebar_open,
            side: (self.history.on && self.sidebar_open).then_some(self.history.side),
            files: Some(self.dock_visible(s, cx)),
            bar: self.bar_pinned,
            figures: self.monitor_bar,
        }
    }

    pub(super) fn open_panel_sets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.panels_now(self.strip_in(window), cx);
        let sets = Sets {
            own: self.panel_sets.clone(),
            now,
            typed: String::new(),
        };
        self.open_list(sets, window, cx);
    }

    /// Opens and closes the panels of `p`. What a policy holds stays as it is.
    pub(super) fn use_panels(&mut self, p: Panels, window: &mut Window, cx: &mut Context<Self>) {
        let policy = settings_page::Policy::current();
        let free = |setting: &str| policy.lock_of(setting).is_none();
        self.sidebar_open = p.sessions;
        self.history.on = p.sessions && p.side.is_some();
        if let Some(side) = p.side.filter(|_| p.sessions) {
            self.history.side = side;
            if side != Side::Details {
                self.history.tool = side;
            }
            if side == Side::Snippets {
                // An error is shown by the panel.
                let _ = self.snippets();
            }
        }
        if free("command_bar_pinned") {
            self.bar_pinned = p.bar;
            self.bar_peek = false;
        }
        if free(super::status_monitor::SETTING) {
            self.monitor_bar = p.figures;
        }
        self.files_open = p.files == Some(true);
        self.files_hidden = p.files == Some(false);
        // The choice of now is newer than what single panes had.
        for t in self.tabs.iter_mut() {
            if let Tab::Terminal(t) = t {
                t.panes.iter_mut().for_each(|p| p.dock = None);
            }
        }
        for s in 0..self.strips.len() {
            if p.files == Some(true) {
                // The automatic rule may say no for what is in front.
                let auto = self.active_files_auto(s);
                let ti = self.active_of(s);
                if auto && let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
                    t.pane_mut().dock = Some(true);
                }
            }
            if self.dock_visible(s, cx) {
                self.ensure_files(s, cx);
            }
        }
        // A panel that went may have had the keyboard.
        self.panel_closes(self.strips.iter().map(|x| x.win).collect());
        if p.files == Some(false) {
            for s in 0..self.strips.len() {
                self.end_hidden_root(s, cx);
            }
        }
        self.save_settings();
        self.refocus_active(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
#[path = "panel_sets_tests.rs"]
mod tests;
