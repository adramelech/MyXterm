//! The details of the highlighted session (SESS-128), a page of the panel under the session list (`sidebar_history`):
//! name, host, user, protocol, port and description. The command box has it as "Session details". Nothing is changed here;
//! the button on the first line opens the session window.

use super::*;
use crate::session_tree::Key;
use myxterm_l10n::{tr, trn};
use myxterm_sessions::Origin;
use myxterm_sessions::ftp::FtpMode;
use myxterm_sessions::s3::S3Service;

const ROW: f32 = 24.0;
const LABEL_W: f32 = 88.0;

/// One line: what it is, its value, and a value that applies because none is set.
struct Line {
    label: &'static str,
    value: String,
    usual: Option<String>,
}

/// What the pane shows.
enum Shown {
    Nothing,
    Many(usize),
    Folder(Vec<String>, u32),
    /// The local shell every list starts with.
    Shell,
    Session(Box<Entry>),
}

fn usual_port(e: &Entry) -> Option<u16> {
    match e.kind {
        Kind::Ssh | Kind::Mosh => Some(22),
        Kind::Telnet => Some(myxterm_sessions::TELNET_PORT),
        Kind::Rdp => Some(myxterm_sessions::RDP_PORT),
        Kind::Vnc => Some(myxterm_sessions::VNC_PORT),
        Kind::Ftp => Some(myxterm_sessions::ftp::DEFAULT_PORT),
        Kind::S3 => match e.s3.service {
            S3Service::Custom => Some(e.s3.security.default_port()),
            // Amazon's is no setting.
            S3Service::Aws => None,
        },
        Kind::Serial | Kind::Local | Kind::Web => None,
    }
}

/// The lines of a session, always the same six, so the panel keeps its height.
fn lines(e: &Entry) -> [Line; 6] {
    let line = |label, value: &str| Line {
        label,
        value: value.to_string(),
        usual: None,
    };
    let (place, at) = match e.kind {
        Kind::Ssh | Kind::Mosh | Kind::Telnet | Kind::Rdp | Kind::Vnc | Kind::Ftp => {
            (tr!(ctx = "session details", "Host"), e.host.clone())
        }
        Kind::S3 if e.s3.service == S3Service::Custom => {
            (tr!(ctx = "session details", "Host"), e.host.clone())
        }
        // A web address without its query, which may hold a token.
        Kind::S3 | Kind::Web => (tr!(ctx = "session details", "Address"), e.label()),
        Kind::Serial => (
            tr!(ctx = "session details", "Serial port"),
            e.serial.port.clone(),
        ),
        Kind::Local => (tr!(ctx = "session details", "Shell"), e.label()),
    };
    let has_user = match e.kind {
        // With S3 it is the access key ID.
        Kind::Ssh | Kind::Mosh | Kind::Rdp | Kind::Web | Kind::S3 => true,
        // The public login has a name of its own.
        Kind::Ftp => !e.ftp.anonymous,
        Kind::Telnet | Kind::Vnc | Kind::Serial | Kind::Local => false,
    };
    let protocol = match (e.kind, e.ftp.mode) {
        (Kind::Ftp, FtpMode::ExplicitTls) => "FTPS", // l10n: not-ui protocol name
        _ => e.kind.name(),
    };
    let usual = usual_port(e);
    let port = e.port.filter(|_| usual.is_some());
    let port_text = port.map(|p| p.to_string()).unwrap_or_default();
    [
        line(tr!(ctx = "session details", "Name"), &e.name),
        line(place, &at),
        line(
            tr!(ctx = "session details", "User name"),
            e.user.as_deref().filter(|_| has_user).unwrap_or_default(),
        ),
        line(tr!(ctx = "session details", "Protocol"), protocol),
        Line {
            usual: usual.filter(|_| port.is_none()).map(|p| p.to_string()),
            ..line(tr!(ctx = "session details", "Port"), &port_text)
        },
        line(
            tr!(ctx = "session details", "Description"),
            e.notes.as_deref().unwrap_or_default(),
        ),
    ]
}

impl Workspace {
    fn details_shown(&self) -> Shown {
        if self.tree.sel.len() > 1 {
            return Shown::Many(self.tree.sel.len());
        }
        let keys = self.selected_keys();
        let key = match &keys[..] {
            [] => return Shown::Nothing,
            [one, ..] => one,
        };
        match key {
            Key::Local => Shown::Shell,
            Key::Folder(path) => {
                let n = self.tree.index.folder(path).map_or(0, |f| f.total);
                Shown::Folder(path.clone(), n)
            }
            Key::Session(id) | Key::Favorite(id) | Key::LocalSaved(id) | Key::SshConfig(id) => {
                match self.entry_by_id(id) {
                    Some(e) => Shown::Session(Box::new(e.clone())),
                    None => Shown::Nothing,
                }
            }
        }
    }

    /// The page of the panel.
    pub(super) fn details_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let note = |text: String| {
            div()
                .px(px(4.0))
                .py(px(6.0))
                .text_color(c(color::TEXT_TERTIARY))
                .child(text)
                .into_any_element()
        };
        let quiet = |label, value: String| Line {
            label,
            value,
            usual: None,
        };
        let content = match self.details_shown() {
            Shown::Nothing => vec![note(
                tr!("Select a session to see its details here.").into(),
            )],
            Shown::Many(n) => vec![note(trn!(
                n = n,
                one = "{n} item selected",
                other = "{n} items selected"
            ))],
            Shown::Shell => vec![
                self.detail_line(
                    0,
                    None,
                    quiet(tr!(ctx = "session details", "Name"), shell_name()),
                    cx,
                ),
                self.detail_line(
                    1,
                    None,
                    quiet(
                        tr!(ctx = "session details", "Protocol"),
                        Kind::Local.name().into(),
                    ),
                    cx,
                ),
            ],
            Shown::Folder(path, n) => vec![
                self.detail_line(
                    0,
                    None,
                    quiet(tr!(ctx = "session details", "Folder"), path.join(" / ")),
                    cx,
                ),
                self.detail_line(
                    1,
                    None,
                    quiet(tr!(ctx = "session details", "Sessions"), n.to_string()),
                    cx,
                ),
            ],
            Shown::Session(e) => {
                let saved = e.origin == Origin::Saved;
                let lines = lines(&e).into_iter().enumerate();
                let mut all: Vec<_> = lines
                    .map(|(i, line)| self.detail_line(i, saved.then_some(&*e.id), line, cx))
                    .collect();
                // Whose words the description is, as in the session window.
                all.extend(self.team_notes_text(&e).map(|(who, changed)| {
                    div()
                        .debug_selector(|| "detail-team".into())
                        .px(px(4.0))
                        .text_color(c(if changed {
                            color::WARN
                        } else {
                            color::TEXT_SECONDARY
                        }))
                        .child(who)
                        .into_any_element()
                }));
                all
            }
        };
        div()
            .id("session-details")
            .debug_selector(|| "session-details".into())
            .flex_1()
            .min_h_0()
            .w_full()
            // A low panel: the lines that don't fit are reached with the wheel.
            .overflow_y_scroll()
            .text_size(px(size::UI_SECONDARY))
            .children(content)
            .into_any_element()
    }

    fn detail_line(
        &self,
        i: usize,
        id: Option<&str>,
        line: Line,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (text, col) = match line.usual {
            Some(usual) => (usual, color::TEXT_TERTIARY),
            None => (line.value.clone(), color::TEXT),
        };
        let value = div()
            .id(("detail", i))
            .debug_selector(move || format!("detail-{i}"))
            .flex_1()
            .min_w_0()
            .h(px(ROW - 2.0))
            .px_1()
            .flex()
            .items_center()
            .rounded(px(size::R_SM))
            .when(!text.is_empty(), |d| {
                let mut start: String = text.chars().take(80).collect();
                if start.len() < text.len() {
                    start.push('\u{2026}');
                }
                d.tooltip(crate::files_panel::tip(start, &[]))
            })
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c(col))
                    .child(text),
            );
        // The way to everything else, on the first line.
        let more = id.filter(|_| i == 0).map(|id| {
            let id = id.to_string();
            focusable_flat(div().id("detail-more"))
                .debug_selector(|| "detail-more".into())
                .flex_none()
                .size(px(ROW - 4.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .tooltip(crate::files_panel::tip(
                    tr!(ctx = "session details", "Edit session"),
                    &[],
                ))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.open_editor(Some(id.clone()), Vec::new(), window, cx)
                }))
                .child("\u{2026}")
        });
        div()
            .h(px(ROW))
            .pl(px(4.0))
            .pr(px(4.0))
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .w(px(LABEL_W))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(line.label),
            )
            .child(value)
            .children(more)
            .into_any_element()
    }

    pub(super) fn toggle_session_details(&mut self, cx: &mut Context<Self>) {
        self.toggle_side_panel(sidebar_history::Side::Details, cx);
        let on = self.side_shown(sidebar_history::Side::Details);
        // The list got lower: the highlighted row stays in sight.
        if on && let Some(i) = self.cursor_row() {
            let nearest = gpui::ScrollStrategy::Nearest;
            self.tree.scroll.scroll_to_item(i, nearest);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext};

    fn on_disk(name: &str) -> Entry {
        let data = myxterm_sessions::data_dir().expect("data dir");
        let store = Store::load(data.join("sessions.toml")).expect("reload");
        let e = store.entries().iter().find(|e| e.name == name);
        e.unwrap_or_else(|| panic!("no session {name}")).clone()
    }

    #[test]
    fn every_selection_has_its_details() {
        in_profile("workspace::session_details::tests::selections_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by every_selection_has_its_details"]
    fn selections_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        ws.update(cx, |ws, cx| ws.toggle_session_details(cx));
        cx.run_until_parked();
        let height = cx
            .debug_bounds("session-details")
            .expect("pane")
            .size
            .height;
        let folder = on_disk("imported-000").folder;
        let id = on_disk("imported-000").id;
        for key in [
            None,
            Some(Key::Local),
            Some(Key::Folder(folder.clone())),
            Some(Key::Session("gone".into())),
            Some(Key::Session(id.clone())),
        ] {
            ws.update(cx, |ws, cx| {
                ws.set_cursor(key.clone());
                let right = match (ws.details_shown(), &key) {
                    (Shown::Nothing, None) | (Shown::Shell, Some(Key::Local)) => true,
                    (Shown::Nothing, Some(Key::Session(k))) => k == "gone",
                    (Shown::Session(e), Some(Key::Session(k))) => e.id == *k,
                    (Shown::Folder(p, n), Some(Key::Folder(_))) => p == folder && n > 0,
                    _ => false,
                };
                assert!(right, "{key:?}");
                cx.notify();
            });
            cx.run_until_parked();
            let now = cx.debug_bounds("session-details").expect("pane");
            assert_eq!(now.size.height, height, "the list never jumps: {key:?}");
        }
        ws.update(cx, |ws, _| {
            let other = Key::Folder(folder.clone());
            ws.tree.sel = [Key::Session(id), other].into_iter().collect();
            assert!(matches!(ws.details_shown(), Shown::Many(2)));
        });
    }

    #[test]
    fn the_page_is_turned_on_and_remembered() {
        in_profile("workspace::session_details::tests::page_child");
    }

    /// Off at first; the command turns it on, also when the sidebar was hidden, and the next start has it. "Commands,
    /// monitor, snippets" shows its own page, not this one. The button opens the session window.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_page_is_turned_on_and_remembered"]
    fn page_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        assert!(cx.debug_bounds("session-details").is_none());
        cx.dispatch_action(ToggleSidebar);
        cx.dispatch_action(ToggleSessionDetails);
        cx.run_until_parked();
        assert!(cx.debug_bounds("session-details").is_some());
        let saved = crate::app_settings::load().0;
        assert!(saved.history_panel && saved.side_panel == "details");
        let next = ws.update_in(cx, |_, window, cx| cx.new(|cx| Workspace::new(window, cx)));
        assert!(next.read_with(cx, |ws, _| ws.side_shown(sidebar_history::Side::Details)));
        drop(next);
        ws.update(cx, |ws, cx| {
            ws.set_cursor(Some(Key::Session(on_disk("imported-000").id)));
            cx.notify();
        });
        cx.run_until_parked();
        let more = cx.debug_bounds("detail-more").expect("the button").center();
        cx.simulate_click(more, Modifiers::none());
        cx.run_until_parked();
        ws.update_in(cx, |ws, window, cx| {
            assert!(ws.editor.is_some());
            ws.close_editor(window, cx);
        });
        cx.dispatch_action(ToggleSessionDetails);
        cx.dispatch_action(ToggleHistoryPanel);
        cx.run_until_parked();
        let side = ws.read_with(cx, |ws, _| ws.history.side.setting());
        assert_eq!(side, "", "the commands");
    }

    #[test]
    fn each_type_has_its_own_lines() {
        let mut e = myxterm_sessions::entry("a", "192.0.2.1", Some("ops"), None);
        for (kind, user, usual) in [
            (Kind::Ssh, "ops", Some("22")),
            (Kind::Mosh, "ops", Some("22")),
            (Kind::Rdp, "ops", Some("3389")),
            (Kind::Telnet, "", Some("23")),
            (Kind::Vnc, "", Some("5900")),
            (Kind::Ftp, "ops", Some("21")),
            (Kind::Web, "ops", None),
            (Kind::S3, "ops", None),
            (Kind::Serial, "", None),
            (Kind::Local, "", None),
        ] {
            e.kind = kind;
            let all = lines(&e);
            assert_eq!(all[2].value, user, "{kind:?}");
            assert_eq!(all[4].usual.as_deref(), usual, "{kind:?}");
        }
        // An address can hold a token.
        e.kind = Kind::Web;
        e.web.url = "https://192.0.2.1/ui?token=made-up#x".into();
        assert_eq!(lines(&e)[1].value, "https://192.0.2.1/ui");
        e.kind = Kind::S3;
        e.s3.service = S3Service::Custom;
        assert_eq!(lines(&e)[4].usual.as_deref(), Some("443"));
        // Which FTP it is; the public login has a user name that isn't the session's.
        e.kind = Kind::Ftp;
        assert_eq!(lines(&e)[3].value, "FTPS");
        e.ftp.mode = FtpMode::Plain;
        e.ftp.anonymous = true;
        let all = lines(&e);
        assert_eq!((&*all[2].value, &*all[3].value), ("", "FTP"));
        e.kind = Kind::Ssh;
        e.port = Some(2222);
        assert_eq!((&*lines(&e)[4].value, &lines(&e)[4].usual), ("2222", &None));
    }
}
