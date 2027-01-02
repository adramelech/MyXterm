//! Which server the left half of a Commander shows (SFTP-112): this computer or one of the servers whose tab is open.
//! Nothing is connected or signed in to here; a pick only binds the half to a connection that is there already.

use super::*;
use crate::list_picker::{ListPicker, PickItem, PickerEvent};

const HERE: &str = "here";

/// A server that can be picked, bound when the list was opened: a tab that comes or goes meanwhile never changes what a
/// row stands for.
enum Choice {
    /// A terminal pane.
    Pane(gpui::WeakEntity<TerminalView>),
    /// A files-only tab.
    Files(gpui::WeakEntity<CommanderView>),
}

pub(super) struct ServerPick {
    /// The window it is drawn in.
    pub(super) win: strips::WinId,
    pub(super) picker: Entity<ListPicker>,
    commander: Entity<CommanderView>,
    choices: Vec<Choice>,
    _sub: Subscription,
}

/// A server's address, its environment and the title of its tab.
type About = (String, Option<String>, String);

/// The rows: this computer first.
fn rows(servers: Vec<About>) -> Vec<PickItem> {
    let row = |id: String, label: String, detail: Option<String>, icon: &'static str| PickItem {
        id: id.into(),
        label: label.into(),
        detail: detail.map(Into::into),
        swatch: None,
        font: None,
        icon: Some(icon.into()),
        words: None,
    };
    let here = crate::commander::this_computer().to_owned();
    let servers = servers
        .into_iter()
        .enumerate()
        .map(|(i, (address, env, tab))| {
            let env = env.as_deref().map(env_label);
            let detail = env.map_or(tab.clone(), |e| format!("{e} \u{b7} {tab}"));
            row(i.to_string(), address, Some(detail), "server")
        });
    std::iter::once(row(HERE.into(), here, None, "desktop"))
        .chain(servers)
        .collect()
}

impl Workspace {
    /// The open servers that `v` could show in its left half.
    fn servers_for(&self, v: &Entity<CommanderView>, cx: &App) -> Vec<(Choice, About)> {
        let shown = v.read(cx);
        let own = shown.connection();
        let mut out = Vec::new();
        for t in &self.tabs {
            match t {
                Tab::Terminal(t) => {
                    for p in &t.panes {
                        let view = p.view.read(cx);
                        let Identity::Ssh(target) = view.identity() else {
                            continue;
                        };
                        // The panes of a tmux window have one connection between them.
                        let second = t.tmux.is_some() && !std::ptr::eq(p, &t.panes[0]);
                        if view.exited() || second || p.conn.as_ref() == Some(own) {
                            continue;
                        }
                        let about = (
                            target.label(),
                            self.pane_env(p, cx),
                            view.title().to_string(),
                        );
                        out.push((Choice::Pane(p.view.downgrade()), about));
                    }
                }
                Tab::Commander(c) if c != v && c.read(cx).carrier().is_some() => {
                    let r = c.read(cx);
                    let env = r.connection().read(cx).environment.clone();
                    let about = (r.label().to_owned(), env, r.title());
                    out.push((Choice::Files(c.downgrade()), about));
                }
                _ => {}
            }
        }
        out
    }

    pub(super) fn open_server_picker(
        &mut self,
        v: &Entity<CommanderView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.palette = None;
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let (choices, about): (Vec<_>, Vec<_>) = self.servers_for(v, cx).into_iter().unzip();
        let none = choices.is_empty();
        let picker = cx.new(|cx| {
            let name = tr!(ctx = "list name", "Files in the left half");
            let mut p = ListPicker::new(name, rows(about), "".into(), true, cx).titled();
            let note = match none {
                true => tr!("Open the other server in an SSH tab first, then choose it here."),
                false => tr!("Servers of open tabs. Open others in an SSH tab first."),
            };
            p.set_status(Some(note.into()), cx);
            p
        });
        let sub = self.hub_subscribe(&picker, cx, |ws, _, ev: &PickerEvent, window, cx| {
            let Some(p) = ws.server_pick.take() else {
                return;
            };
            let had = p.picker.read(cx).has_focus(window, cx);
            match ws.tabs.get(ws.active_in(window)) {
                Some(Tab::Commander(c)) if *c == p.commander => {
                    // Not after a click into something else, which closed it.
                    if had || ws.keyboard_is_free(window, cx) {
                        window.focus(&p.commander.focus_handle(cx), cx);
                    }
                }
                _ => ws.list_closed(had, None, window, cx),
            }
            if let PickerEvent::Picked(id) = ev {
                match id.parse().ok().and_then(|i: usize| p.choices.get(i)) {
                    Some(choice) => ws.bind_left_half(&p.commander, choice, cx),
                    None => p.commander.update(cx, |v, cx| v.show_this_computer(cx)),
                }
            }
            cx.notify();
        });
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        self.server_pick = Some(ServerPick {
            win,
            picker,
            commander: v.clone(),
            choices,
            _sub: sub,
        });
        cx.notify();
    }

    fn bind_left_half(
        &mut self,
        v: &Entity<CommanderView>,
        choice: &Choice,
        cx: &mut Context<Self>,
    ) {
        let found = match choice {
            Choice::Pane(view) => view.upgrade().and_then(|view| {
                let fc = self.file_conn_of(&view, cx)?;
                let title = view.read(cx).title().to_string();
                Some((fc, view.downgrade(), title, true))
            }),
            Choice::Files(c) => c.upgrade().and_then(|c| {
                let c = c.read(cx);
                let pane = c.carrier()?.downgrade();
                Some((c.connection().clone(), pane, c.title(), false))
            }),
        };
        match found {
            Some((fc, pane, title, files)) => {
                v.update(cx, |v, cx| v.set_guest(fc, pane, title, files, cx))
            }
            None => self.info = Some(tr!("That tab was closed.").to_owned()),
        }
    }

    pub(super) fn server_picker_box(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.server_pick.as_ref().filter(|p| p.win == win)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_names_the_server_its_environment_and_its_tab() {
        let r = rows(vec![(
            "ops@a.example:22".into(),
            Some("prod".into()),
            "web".into(),
        )]);
        assert_eq!(r[0].id.as_ref(), HERE);
        assert_eq!(r[1].label.as_ref(), "ops@a.example:22");
        let detail = r[1].detail.as_deref().expect("a detail");
        assert!(
            detail.contains("PROD") && detail.ends_with("web"),
            "{detail}"
        );
    }
}
