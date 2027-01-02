//! The details of the highlighted session (SESS-128), a page of the panel under the session list (`sidebar_history`):
//! name, host, user, protocol, port and description. A click on a value edits it in place; the field is the one of a
//! rename in the list (Enter saves, Escape cancels). Leaving it saves a name or a description, as a rename does; about a
//! changed host, user or port it asks ([`Left`]). The command box has the page as "Session details".
//!
//! The checks are the session window's. What it would ask about (where a PROD session goes), and where or as whom a
//! session with a saved login signs in, is not saved here: the session window opens with the new value filled in, and
//! saves when the user presses Save there. So the rules exist only once, and nothing is saved that wasn't seen.

use super::sidebar_tree::EditTarget;
use super::*;
use crate::session_editor::{Detail, SessionEditor};
use crate::session_tree::Key;
use myxterm_l10n::{tr, trn};
use myxterm_sessions::ftp::FtpMode;
use myxterm_sessions::s3::S3Service;
use myxterm_sessions::{Op, Origin};

const ROW: f32 = 24.0;
const LABEL_W: f32 = 88.0;

/// One line: what it is, its value, a value that applies because none is set, and what can be edited.
struct Line {
    label: &'static str,
    value: String,
    usual: Option<String>,
    edits: Option<Detail>,
}

/// The field of a host, a user or a port was left with another value. The field stays open below the question: Escape goes
/// back to it, with what was typed.
#[derive(Clone)]
pub(super) struct Left {
    then: Then,
    /// What had the keyboard then.
    back: Option<FocusHandle>,
    /// The value can be saved.
    pub valid: bool,
}

/// What goes on after the answer.
#[derive(Clone)]
pub(super) enum Then {
    /// Whatever has the keyboard since: what was clicked is there already.
    Stay,
    /// Another field, with this text (a detail's: with its value).
    Field(EditTarget, String),
    /// The session window.
    Editor(Option<String>, Vec<String>),
    /// The session itself, also in another tab.
    Open(String, bool),
    Quit {
        window_close: bool,
    },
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
        Kind::Rlogin => Some(e.rlogin.default_port()),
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

/// Whether a saved login is sent for this session: its own or the one its folder gives it (`signs`, SESS-002), its proxy's
/// or its Remote Desktop Gateway's.
fn has_login(e: &Entry, signs: &myxterm_sessions::Resolved) -> bool {
    let proxy = e.ssh.proxy.as_ref().and_then(|p| p.credential.as_ref());
    let gateway = (e.desktop.gateway.as_ref()).and_then(|g| g.credential.as_ref());
    let own = e.credential.as_ref().or(signs.credential.as_ref());
    own.or(proxy).or(gateway).is_some()
}

/// The lines of a session, always the same six, so the pane keeps its height. `edits`: it is a saved one.
fn lines(e: &Entry, edits: bool) -> [Line; 6] {
    let line = |label, value: &str, detail: Option<Detail>| Line {
        label,
        value: value.to_string(),
        usual: None,
        edits: detail.filter(|_| edits),
    };
    let host = tr!(ctx = "session details", "Host");
    let (place, at, place_edits) = match e.kind {
        Kind::Ssh
        | Kind::Mosh
        | Kind::Telnet
        | Kind::Rlogin
        | Kind::Rdp
        | Kind::Vnc
        | Kind::Ftp => (host, e.host.clone(), Some(Detail::Host)),
        Kind::S3 if e.s3.service == S3Service::Custom => (host, e.host.clone(), Some(Detail::Host)),
        // Amazon's address is the region: a choice of the session window.
        Kind::S3 => (tr!(ctx = "session details", "Address"), e.label(), None),
        // Without its query, which may hold a token; so it isn't edited here either.
        Kind::Web => (tr!(ctx = "session details", "Address"), e.label(), None),
        Kind::Serial => (
            tr!(ctx = "session details", "Serial port"),
            e.serial.port.clone(),
            None,
        ),
        Kind::Local => (tr!(ctx = "session details", "Shell"), e.label(), None),
    };
    let has_user = match e.kind {
        // With S3 it is the access key ID.
        Kind::Ssh | Kind::Mosh | Kind::Rlogin | Kind::Rdp | Kind::Web | Kind::S3 => true,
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
        line(
            tr!(ctx = "session details", "Name"),
            &e.name,
            Some(Detail::Name),
        ),
        line(place, &at, place_edits),
        line(
            tr!(ctx = "session details", "User name"),
            e.user.as_deref().filter(|_| has_user).unwrap_or_default(),
            has_user.then_some(Detail::User),
        ),
        line(tr!(ctx = "session details", "Protocol"), protocol, None),
        Line {
            usual: usual.filter(|_| port.is_none()).map(|p| p.to_string()),
            ..line(
                tr!(ctx = "session details", "Port"),
                &port_text,
                usual.map(|_| Detail::Port),
            )
        },
        line(
            tr!(ctx = "session details", "Description"),
            &in_one_line(e.notes.as_deref().unwrap_or_default()),
            Some(Detail::Notes),
        ),
    ]
}

/// A description from a file can have several lines. Here it is one, and the file keeps its own until it is changed.
fn in_one_line(notes: &str) -> String {
    let lines = notes.split(['\n', '\r']).map(str::trim);
    lines
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text`, the value of `detail`, as a question about it shows it: in one line, a port that isn't set as the usual one.
fn said(e: &Entry, detail: Detail, text: &str) -> String {
    let usual = usual_port(e).filter(|_| detail == Detail::Port && text.is_empty());
    if let Some(port) = usual {
        return port.to_string();
    }
    if text.is_empty() {
        return tr!(ctx = "session field value", "none").into();
    }
    let mut out: String = text.chars().take(80).collect();
    if out.len() < text.len() {
        out.push('\u{2026}');
    }
    out
}

/// What the field for `detail` starts with, if it can be edited.
fn value_of(e: &Entry, detail: Detail) -> Option<String> {
    let mut lines = lines(e, true).into_iter();
    lines.find(|l| l.edits == Some(detail)).map(|l| l.value)
}

impl Workspace {
    /// The open field has another value than the saved one, for a host, a user or a port: the session, which one, the text.
    /// The host of session `id` with another text in its field, not kept yet.
    #[cfg(test)]
    pub(super) fn edit_host_for_test(
        &mut self,
        id: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_detail(EditTarget::Detail(id.into(), Detail::Host), window, cx);
        let input = self.tree.edit.as_ref().expect("the field").input.clone();
        input.update(cx, |i, cx| i.set_text(text, cx));
    }

    pub(super) fn detail_changed(&self, cx: &App) -> bool {
        self.changed_detail(cx).is_some()
    }

    fn changed_detail(&self, cx: &App) -> Option<(Entry, Detail, String)> {
        let edit = self.tree.edit.as_ref()?;
        let EditTarget::Detail(id, detail) = &edit.target else {
            return None;
        };
        let saved = self.store.as_ref()?.get(id).filter(|_| detail.leads())?;
        let text = edit.input.read(cx).text().trim().to_string();
        (value_of(saved, *detail)? != text).then(|| (saved.clone(), *detail, text))
    }

    /// A detail of this session is being edited.
    pub(super) fn edits_detail_of(&self, id: &str) -> bool {
        (self.tree.edit.as_ref())
            .is_some_and(|e| matches!(&e.target, EditTarget::Detail(of, _) if of == id))
    }

    /// Something else begins while a detail's field is open with another value: that is asked about first, and `then` goes on
    /// after the answer. False: nothing to ask.
    pub(super) fn detail_asks(
        &mut self,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((old, detail, text)) = self.changed_detail(cx) else {
            return false;
        };
        if self.asked_elsewhere(window) {
            self.in_main(cx, move |ws, window, cx| {
                window.activate_window();
                ws.detail_asks(then, window, cx);
            });
            return true;
        }
        if self.tree.confirm.is_some() {
            return true;
        }
        let field = (lines(&old, true).into_iter())
            .find(|l| l.edits == Some(detail))
            .map_or("", |l| l.label);
        let mut say = vec![tr!(
            "{field} of {name}: {old} \u{2192} {new}",
            field = field,
            name = old.name,
            old = said(&old, detail, &value_of(&old, detail).unwrap_or_default()),
            new = said(&old, detail, &text)
        )];
        let wrong = SessionEditor::with_detail(&old, detail, &text, window, cx).err();
        say.extend(
            wrong
                .as_ref()
                .map(|why| tr!("It can't be saved: {why}.", why = why.trim_end_matches('.'))),
        );
        let prod = (old.environment.as_deref()).is_some_and(myxterm_sessions::is_prod_env);
        let confirm = super::sidebar_tree::Confirm {
            title: tr!("Discard changes or save?").into(),
            lines: say,
            prod: usize::from(prod),
            button: tr!(button, ctx = "changed detail", "Save").into(),
            alt: None,
            action: super::sidebar_tree::ConfirmAction::LeftDetail(Box::new(Left {
                then,
                back: window.focused(cx),
                valid: wrong.is_none(),
            })),
            at: super::sidebar_tree::Stop::Cancel,
        };
        self.ask(confirm, window, cx);
        let now = cx.background_executor().now();
        self.tree.confirm_came_up.shown(true, now);
        true
    }

    /// The field of a host, a user or a port hasn't the keyboard any more. Called again with every frame until that is settled.
    pub(super) fn leave_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Another program is in front, to copy the address from for example: the field stays as it is.
        if !window.is_window_active() {
            return;
        }
        if self.changed_detail(cx).is_none() {
            return self.end_edit(true, window, cx);
        }
        // The click that left it does what it does first; so does a menu or a box that it opened.
        let busy = self.tree.pressed.get()
            || self.menu.is_some()
            || self.palette.is_some()
            || self.asks_in(window);
        if !busy {
            self.detail_asks(Then::Stay, window, cx);
        }
    }

    /// While such a field is open, over the main window: whether a mouse button is down.
    pub(super) fn details_mouse(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let edit = self.tree.edit.as_ref()?;
        if !matches!(&edit.target, EditTarget::Detail(_, d) if d.leads()) {
            self.tree.pressed.set(false);
            return None;
        }
        let (pressed, ws) = (self.tree.pressed.clone(), cx.weak_entity());
        let listen = move |window: &mut Window| {
            let down = pressed.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                if phase.capture() {
                    down.set(true);
                }
            });
            window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                if phase.capture() && pressed.replace(false) {
                    // After what the click does.
                    let ws = ws.clone();
                    cx.defer(move |cx| {
                        let _ = ws.update(cx, |_, cx| cx.notify());
                    });
                }
            });
        };
        let canvas = gpui::canvas(|_, _, _| {}, move |_, _, window, _| listen(window));
        Some(canvas.absolute().size_0())
    }

    /// The question about the left field is answered: `save` does what Enter in the field does, with its checks.
    pub(super) fn left_answered(
        &mut self,
        left: Left,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if save {
            self.commit_edit(false, window, cx);
            if self.tree.edit.is_some() {
                // Refused: the field says why.
                return self.show_detail_field(window, cx);
            }
            if self.editor.is_some() {
                // The session window has the value, and the keyboard.
                return;
            }
        } else {
            self.end_edit(true, window, cx);
        }
        match left.then {
            Then::Stay => match left.back.filter(|h| h.is_rendered(window)) {
                Some(back) => window.focus(&back, cx),
                None => self.refocus_active(window, cx),
            },
            Then::Field(target @ EditTarget::Detail(..), _) => self.edit_detail(target, window, cx),
            Then::Field(target, text) => self.begin_edit(target, &text, window, cx),
            Then::Editor(id, folder) => self.open_editor(id, folder, window, cx),
            Then::Open(id, new) => {
                if let Some(e) = self.entry_by_id(&id).cloned() {
                    self.open_entry(&e, new, window, cx);
                }
            }
            Then::Quit { window_close } => self.quit_goes_on(window_close, window, cx),
        }
        cx.notify();
    }

    /// Escape on that question, or a click beside it: back to the field.
    pub(super) fn back_to_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.confirm = None;
        self.show_detail_field(window, cx);
    }

    /// The open field is on screen, wherever the click went that left it, and has the keyboard.
    fn show_detail_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.tree.edit.as_ref() else {
            return;
        };
        let (field, target) = (edit.input.focus_handle(cx), edit.target.clone());
        if let EditTarget::Detail(id, _) = &target {
            self.show_side_panel(sidebar_history::Side::Details, cx);
            if !matches!(self.details_shown(), Shown::Session(e) if e.id == *id) {
                let folder = self.entry_by_id(id).map(|e| e.folder.clone());
                self.show_folder(&folder.unwrap_or_default());
                self.tree.sel.clear();
                self.set_cursor(Some(Key::Session(id.clone())));
                self.refresh_tree();
                self.scroll_to_cursor();
            }
        }
        window.focus(&field, cx);
        cx.notify();
    }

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
            edits: None,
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
                let lines = lines(&e, saved).into_iter().enumerate();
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
            .on_key_down(cx.listener(Self::detail_key))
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
        let target = id
            .zip(line.edits)
            .map(|(id, d)| EditTarget::Detail(id.to_string(), d));
        let editing =
            target.is_some() && self.tree.edit.as_ref().map(|e| &e.target) == target.as_ref();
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
        let value =
            match target {
                Some(target) if !editing => focusable_flat(value)
                    .cursor_text()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.edit_detail(target.clone(), window, cx)
                    })),
                _ => value,
            };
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
        // The field is narrow: why a value is wrong stands above it, in full.
        let why = self.tree.edit.as_ref().filter(|_| editing);
        let why = why.and_then(|e| e.error.clone()).map(|why| {
            let card = div()
                .debug_selector(|| "detail-error".into())
                .mb(px(4.0))
                .max_w(px(280.0))
                .px_2()
                .py_1()
                .rounded(px(size::R_SM))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::ERROR))
                .shadow(theme::elevation(2))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::ERROR))
                .child(why);
            let above = gpui::anchored()
                .anchor(gpui::Anchor::BottomLeft)
                .snap_to_window_with_margin(px(8.0))
                .child(card);
            let place = div().absolute().top_0().left(px(4.0));
            place.child(gpui::deferred(above).with_priority(1))
        });
        div()
            .relative()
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
            .children(if editing { self.edit_field() } else { None })
            .when(!editing, |d| d.child(value))
            .children(more)
            .children(why)
            .into_any_element()
    }

    /// Opens the field on a value. A value that is still being edited is saved first, as if the field was left.
    fn edit_detail(&mut self, target: EditTarget, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.tree_lock_reason() {
            self.banner = Some(tr!("Can't change the session: {why}.", why = why));
            cx.notify();
            return;
        }
        if self.detail_asks(Then::Field(target.clone(), String::new()), window, cx) {
            return;
        }
        self.commit_edit(true, window, cx);
        // What it is now: that can have changed it.
        let EditTarget::Detail(id, detail) = &target else {
            return;
        };
        let now = self.entry_by_id(id).and_then(|e| value_of(e, *detail));
        if let Some(now) = now {
            self.begin_edit(target, &now, window, cx);
        }
    }

    fn detail_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(EditTarget::Detail(id, detail)) =
            self.tree.edit.as_ref().map(|e| e.target.clone())
        else {
            return;
        };
        match ev.keystroke.key.as_str() {
            "enter" => self.commit_edit(false, window, cx),
            "escape" => self.end_edit(false, window, cx),
            // Leaves it, and goes on to the next value (Shift: the one before).
            "tab" => {
                let back = ev.keystroke.modifiers.shift;
                let next = self.entry_by_id(&id).and_then(|e| {
                    let mut can: Vec<Detail> =
                        lines(e, true).into_iter().filter_map(|l| l.edits).collect();
                    if back {
                        can.reverse();
                    }
                    can.into_iter().skip_while(|d| *d != detail).nth(1)
                });
                let next = next.map(|d| EditTarget::Detail(id, d));
                let then = match next.clone() {
                    Some(next) => Then::Field(next, String::new()),
                    None => Then::Stay,
                };
                if !self.detail_asks(then, window, cx) {
                    self.commit_edit(false, window, cx);
                    if let Some(next) = next.filter(|_| self.tree.edit.is_none()) {
                        self.edit_detail(next, window, cx);
                    }
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The new value of a detail, checked as in the session window. `Ok`: it is saved, or the session window has it
    /// and the keyboard.
    pub(super) fn commit_detail(
        &mut self,
        id: &str,
        detail: Detail,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(old) = self.store.as_ref().and_then(|s| s.get(id)).cloned() else {
            return Ok(());
        };
        let now = value_of(&old, detail);
        // Unchanged; and a session always has a name.
        if now.is_none_or(|now| now == text) || (detail == Detail::Name && text.is_empty()) {
            return Ok(());
        }
        let new = SessionEditor::with_detail(&old, detail, text, window, cx)?;
        // A saved login belongs to one place and one user (GHSA-46cm-f6wh-mw2h): the window shows it beside them.
        let moves = detail.leads() && has_login(&old, &self.signs_shown(&old));
        if moves || !crate::session_editor::risky_changes(&old, &new, false).is_empty() {
            if let Some(why) = self.tree_lock_reason() {
                return Err(why.into());
            }
            self.tree.edit = None;
            self.open_editor(Some(id.to_string()), Vec::new(), window, cx);
            if let Some(ed) = &self.editor {
                self.editor_from_details = true;
                ed.update(cx, |ed, cx| ed.fill_in(detail, text, window, cx));
            }
            return Ok(());
        }
        let done = tr!("Changed the details of {name}.", name = new.name);
        self.tree_apply(Op::Edit(Box::new(new)), done, cx)
            // As in the session window: open tabs follow what was typed here.
            .map(|_| self.sync_unbind(id))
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
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    type Ws<'a> = &'a Entity<Workspace>;

    fn on_disk(name: &str) -> Entry {
        let data = myxterm_sessions::data_dir().expect("data dir");
        let store = Store::load(data.join("sessions.toml")).expect("reload");
        let e = store.entries().iter().find(|e| e.name == name);
        e.unwrap_or_else(|| panic!("no session {name}")).clone()
    }

    /// Changes the saved session `name` as the session window does, and highlights it.
    fn with(ws: Ws, name: &str, cx: &mut VisualTestContext, change: impl FnOnce(&mut Entry)) {
        let mut e = on_disk(name);
        change(&mut e);
        ws.update(cx, |ws, cx| {
            let id = e.id.clone();
            let store = ws.store.as_mut().expect("store");
            assert!(store.update(e).expect("saved"));
            ws.refresh_tree();
            ws.tree.sel.clear();
            ws.set_cursor(Some(Key::Session(id)));
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn click(what: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(what).unwrap_or_else(|| panic!("{what}"));
        cx.simulate_click(at.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// Clicks line `i`, types over its value and presses `keys`.
    fn put(what: &'static str, text: &str, keys: &str, cx: &mut VisualTestContext) {
        click(what, cx);
        cx.simulate_input(text);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    fn editing(ws: Ws, cx: &mut VisualTestContext) -> Option<Detail> {
        ws.read_with(cx, |ws, _| match ws.tree.edit.as_ref()?.target {
            EditTarget::Detail(_, d) => Some(d),
            _ => None,
        })
    }

    /// The question about a left field: its lines and whether it is about a PROD session.
    fn asks(ws: Ws, cx: &mut VisualTestContext) -> Option<(Vec<String>, bool)> {
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            let c = ws.tree.confirm.as_ref()?;
            assert_eq!(c.title, "Discard changes or save?");
            Some((c.lines.clone(), c.prod > 0))
        })
    }

    /// It was read: what is pressed now is an answer.
    fn answer(ws: Ws, keys: &str, cx: &mut VisualTestContext) {
        assert!(asks(ws, cx).is_some(), "it asks");
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert!(asks(ws, cx).is_none(), "{keys} answers it");
    }

    /// `imported-000` is highlighted, an SSH session on 192.0.2.1 in `environment`, its details are shown.
    fn one_session<'a>(
        environment: Option<&str>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let (ws, cx) = open(cx, 3);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        cx.update(|window, _| window.activate_window());
        ws.update(cx, |ws, cx| ws.toggle_session_details(cx));
        with(&ws, NAME, cx, |e| {
            e.kind = Kind::Ssh;
            e.host = "192.0.2.1".into();
            (e.port, e.user) = (None, Some("ops".into()));
            e.environment = environment.map(Into::into);
            e.credential = None;
        });
        (ws, cx)
    }

    const NAME: &str = "imported-000";

    fn host() -> String {
        on_disk(NAME).host
    }

    #[test]
    fn a_changed_detail_that_is_left_is_asked_about() {
        in_profile("workspace::session_details::tests::left_child");
    }

    /// The click goes on after the answer. Discard has the keyboard; Escape and a click beside the question go back to the
    /// field, with what was typed.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_changed_detail_that_is_left_is_asked_about"]
    fn left_child(cx: &mut TestAppContext) {
        let (ws, cx) = one_session(None, cx);
        let text = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                let edit = ws.tree.edit.as_ref().expect("the field");
                edit.input.read(cx).text().to_string()
            })
        };
        // Not changed: nothing to ask.
        put("detail-1", "192.0.2.1", "", cx);
        click("detail-5", cx);
        assert_eq!(
            (asks(&ws, cx), editing(&ws, cx)),
            (None, Some(Detail::Notes))
        );
        // Another value.
        put("detail-1", "192.0.2.2", "", cx);
        click("detail-5", cx);
        let line = "Host of imported-000: 192.0.2.1 \u{2192} 192.0.2.2";
        assert_eq!(asks(&ws, cx), Some((vec![line.into()], false)));
        assert_eq!(host(), "192.0.2.1");
        answer(&ws, "enter", cx);
        assert_eq!(
            (host().as_str(), editing(&ws, cx)),
            ("192.0.2.1", Some(Detail::Notes))
        );
        put("detail-1", "192.0.2.2", "", cx);
        click("detail-5", cx);
        assert!(asks(&ws, cx).is_some());
        click("tree-confirm-ok", cx);
        assert_eq!(
            (host().as_str(), editing(&ws, cx)),
            ("192.0.2.2", Some(Detail::Notes))
        );
        // Tab leaves it, too.
        put("detail-2", "root", "tab", cx);
        answer(&ws, "tab enter", cx);
        assert_eq!(on_disk(NAME).user.as_deref(), Some("root"));
        assert_eq!(editing(&ws, cx), Some(Detail::Port));
        cx.simulate_input("2222");
        cx.simulate_keystrokes("shift-tab");
        let line = "Port of imported-000: 22 \u{2192} 2222";
        assert_eq!(asks(&ws, cx), Some((vec![line.into()], false)));
        // Back to the field, and Enter saves there as ever.
        for back in ["escape", ""] {
            match back {
                "" => cx.simulate_click(gpui::point(px(5.0), px(5.0)), Modifiers::none()),
                key => answer(&ws, key, cx),
            }
            assert_eq!(asks(&ws, cx), None);
            assert_eq!(
                (editing(&ws, cx), text(cx).as_str()),
                (Some(Detail::Port), "2222")
            );
            cx.simulate_keystrokes("tab");
            assert!(asks(&ws, cx).is_some(), "asked again");
        }
        answer(&ws, "escape", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!((asks(&ws, cx), on_disk(NAME).port), (None, Some(2222)));
        // What can't be saved: the question says why, and Save does nothing.
        put("detail-4", "99999", "tab", cx);
        let said = asks(&ws, cx).expect("asks").0;
        assert!(
            said.len() == 2 && said[1].contains("can't be saved"),
            "{said:?}"
        );
        click("tree-confirm-ok", cx);
        assert!(asks(&ws, cx).is_some());
        answer(&ws, "tab enter", cx);
        assert_eq!(on_disk(NAME).port, Some(2222), "discarded: Tab stays on it");
        // Save does what Enter does: refused, it is in the field again, which says why.
        put("detail-4", "2223", "tab", cx);
        ws.update(cx, |ws, _| ws.tree.locked = true);
        answer(&ws, "tab enter", cx);
        assert_eq!(
            (editing(&ws, cx), text(cx).as_str()),
            (Some(Detail::Port), "2223")
        );
        assert!(ws.read_with(cx, |ws, _| ws.tree.edit.as_ref().unwrap().error.is_some()));
        ws.update(cx, |ws, _| ws.tree.locked = false);
        cx.simulate_keystrokes("escape");
        assert_eq!((asks(&ws, cx), on_disk(NAME).port), (None, Some(2222)));
        // An emptied host as well.
        put("detail-1", "", "backspace tab", cx);
        let said = asks(&ws, cx).expect("asks").0;
        assert!(said.len() == 2 && said[0].ends_with("none"), "{said:?}");
        answer(&ws, "enter", cx);
        assert_eq!(host(), "192.0.2.2");
    }

    #[test]
    fn a_question_about_a_detail_is_answered_by_nothing_else() {
        in_profile("workspace::session_details::tests::meant_for_another_child");
    }

    /// The terminal is clicked and typed in at once; a key is held; the click was a double click.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_question_about_a_detail_is_answered_by_nothing_else"]
    fn meant_for_another_child(cx: &mut TestAppContext) {
        use super::super::panel_tests::ssh_tab;
        cx.executor().allow_parking();
        let (ws, cx) = one_session(None, cx);
        let s = ssh_tab(&ws, "lab-a", cx);
        put("detail-1", "192.0.2.2", "", cx);
        let at = s.view.read_with(cx, |v, _| v.bounds_for_test());
        cx.simulate_click(at.expect("drawn").center(), Modifiers::none());
        assert!(asks(&ws, cx).is_some());
        let at_once = |keys: &str, cx: &mut VisualTestContext| {
            for key in keys.split(' ') {
                cx.simulate_keystrokes(key);
                let pause = std::time::Duration::from_millis(400);
                cx.executor().advance_clock(pause);
            }
            assert!(asks(&ws, cx).is_some(), "{keys}");
        };
        at_once("l s enter escape space enter", cx);
        assert_eq!(host(), "192.0.2.1");
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        let enter = gpui::Keystroke::parse("enter").expect("a key");
        cx.simulate_event(KeyDownEvent {
            keystroke: enter.clone(),
            is_held: true,
            prefer_character_input: false,
        });
        assert!(asks(&ws, cx).is_some(), "a held key");
        cx.simulate_event(gpui::KeyUpEvent { keystroke: enter });
        let discard = cx.debug_bounds("tree-confirm-cancel").expect("Discard");
        for up in [false, true] {
            let (position, button) = (discard.center(), gpui::MouseButton::Left);
            let click_count = 2;
            match up {
                false => cx.simulate_event(MouseDownEvent {
                    position,
                    button,
                    click_count,
                    ..Default::default()
                }),
                true => cx.simulate_event(gpui::MouseUpEvent {
                    position,
                    button,
                    click_count,
                    ..Default::default()
                }),
            }
        }
        assert!(asks(&ws, cx).is_some(), "the second half of a double click");
        // Answered, the terminal that was clicked has the keyboard.
        answer(&ws, "tab enter", cx);
        assert_eq!(host(), "192.0.2.2");
        let has = s.view.read_with(cx, |v, cx| v.focus_handle(cx));
        assert!(cx.update(|window, _| has.is_focused(window)));
    }

    #[test]
    fn a_changed_detail_is_asked_about_wherever_one_goes() {
        in_profile("workspace::session_details::tests::goes_child");
    }

    /// Another session, the panel hidden, the session window, connecting, quitting; but not another program.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_changed_detail_is_asked_about_wherever_one_goes"]
    fn goes_child(cx: &mut TestAppContext) {
        let (ws, cx) = one_session(None, cx);
        let put = |cx: &mut VisualTestContext| put("detail-1", "192.0.2.2", "", cx);
        let id = on_disk(NAME).id;
        let shows = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| match ws.details_shown() {
                Shown::Session(e) => Some(e.name.clone()),
                _ => None,
            })
        };
        // Another program is in front, to copy the address from: the field stays, changed or not.
        for text in ["", "192.0.2.2"] {
            super::tests::put("detail-1", text, "", cx);
            cx.deactivate_window();
            cx.run_until_parked();
            assert_eq!(
                (asks(&ws, cx), editing(&ws, cx)),
                (None, Some(Detail::Host))
            );
            cx.update(|window, _| window.activate_window());
            cx.run_until_parked();
            assert_eq!(
                (asks(&ws, cx), editing(&ws, cx)),
                (None, Some(Detail::Host))
            );
            cx.simulate_input("8");
            cx.simulate_keystrokes("escape");
            assert_eq!(host(), "192.0.2.1");
        }
        // Another session in the list: it is chosen, and Escape comes back.
        let other: &'static str = ws.read_with(cx, |ws, _| {
            let is = |i: &usize| matches!(ws.key_at(*i), Some(Key::Session(o)) if o != id);
            let row = (0..ws.tree.rows.len()).find(is).expect("another one");
            format!("session-row-{row}").leak()
        });
        put(cx);
        click(other, cx);
        answer(&ws, "escape", cx);
        assert_eq!(shows(cx).as_deref(), Some(NAME));
        assert_eq!(editing(&ws, cx), Some(Detail::Host));
        click(other, cx);
        answer(&ws, "enter", cx);
        assert!(
            shows(cx).is_some_and(|n| n != NAME),
            "the one that was clicked"
        );
        assert_eq!((host().as_str(), editing(&ws, cx)), ("192.0.2.1", None));
        ws.update(cx, |ws, cx| {
            ws.set_cursor(Some(Key::Session(id.clone())));
            cx.notify();
        });
        cx.run_until_parked();
        // The panel is hidden.
        put(cx);
        cx.dispatch_action(ToggleSessionDetails);
        answer(&ws, "escape", cx);
        assert!(cx.debug_bounds("session-details").is_some());
        assert_eq!(editing(&ws, cx), Some(Detail::Host));
        cx.dispatch_action(ToggleSidebar);
        answer(&ws, "enter", cx);
        assert!(ws.read_with(cx, |ws, _| !ws.sidebar_open));
        cx.dispatch_action(ToggleSidebar);
        cx.run_until_parked();
        // The session window has what is saved.
        for (keys, want) in [("enter", "192.0.2.1"), ("tab enter", "192.0.2.2")] {
            put(cx);
            cx.dispatch_action(EditSession);
            assert!(ws.read_with(cx, |ws, _| ws.editor.is_none()));
            answer(&ws, keys, cx);
            let ed = ws.read_with(cx, |ws, _| ws.editor.clone()).expect("open");
            let form = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
            assert_eq!((form.host.as_str(), host().as_str()), (want, want));
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
        // F2 for the name in the list.
        super::tests::put("detail-1", "192.0.2.3", "", cx);
        ws.update_in(cx, |ws, window, cx| ws.start_rename(window, cx));
        answer(&ws, "enter", cx);
        let target = ws.read_with(cx, |ws, _| ws.tree.edit.as_ref().map(|e| e.target.clone()));
        assert_eq!(target, Some(EditTarget::RenameSession(id.clone())));
        cx.simulate_keystrokes("escape");
        // Connected with the new address: nothing is opened before the answer.
        with(&ws, NAME, cx, |e| {
            e.kind = Kind::Rdp;
            e.host = "192.0.2.1".into();
            // In a tab, whose card asks for the sign-in first.
            e.desktop.embed = Some(true);
        });
        put(cx);
        let tabs = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs.len());
        let before = tabs(cx);
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(&id).expect("saved").clone();
            ws.open_entry(&e, false, window, cx)
        });
        assert_eq!(tabs(cx), before);
        answer(&ws, "tab enter", cx);
        assert_eq!((tabs(cx), host().as_str()), (before + 1, "192.0.2.2"));
        // Quitting.
        super::tests::put("detail-1", "192.0.2.3", "", cx);
        let quits = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            super::super::quit_tests::QUITS.load(std::sync::atomic::Ordering::SeqCst)
        };
        let before = quits(cx);
        for (keys, more) in [("escape", 0), ("enter", 1)] {
            let now = ws.update_in(cx, |ws, window, cx| ws.request_quit(window, cx));
            assert!(!now, "asked first");
            answer(&ws, keys, cx);
            assert_eq!(quits(cx), before + more, "{keys}");
        }
    }

    #[test]
    fn a_left_detail_of_a_prod_session_is_saved_in_its_window() {
        in_profile("workspace::session_details::tests::left_prod_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_left_detail_of_a_prod_session_is_saved_in_its_window"]
    fn left_prod_child(cx: &mut TestAppContext) {
        let (ws, cx) = one_session(Some("PROD"), cx);
        put("detail-1", "192.0.2.2", "", cx);
        click("detail-5", cx);
        assert!(asks(&ws, cx).expect("asks").1, "it says PROD");
        answer(&ws, "tab enter", cx);
        // As after Enter in the field.
        let ed = ws.read_with(cx, |ws, _| ws.editor.clone()).expect("open");
        let form = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
        assert_eq!(
            (form.host.as_str(), host().as_str()),
            ("192.0.2.2", "192.0.2.1")
        );
        assert_eq!(editing(&ws, cx), None);
    }

    #[test]
    fn details_are_shown_and_edited_below_the_list() {
        in_profile("workspace::session_details::tests::edited_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by details_are_shown_and_edited_below_the_list"]
    fn edited_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        ws.update(cx, |ws, cx| ws.toggle_session_details(cx));
        cx.run_until_parked();
        let name = "imported-000";
        with(&ws, name, cx, |e| {
            e.kind = Kind::Ssh;
            e.environment = None;
            e.credential = None;
        });
        // Enter saves one value: one change, one undo, nothing else differs.
        let before = on_disk(name);
        put("detail-1", "192.0.2.99", "enter", cx);
        assert_eq!(editing(&ws, cx), None);
        let want = Entry {
            host: "192.0.2.99".into(),
            ..before.clone()
        };
        assert_eq!(on_disk(name), want);
        let tree = ws.read_with(cx, |ws, _| ws.tree.focus.clone());
        assert!(cx.update(|window, _| tree.is_focused(window)));
        ws.update(cx, |ws, cx| ws.tree_undo(None, cx));
        assert_eq!(on_disk(name), before);
        // Escape changes nothing; neither does an empty name.
        put("detail-2", "someone", "escape", cx);
        put("detail-0", "", "backspace enter", cx);
        assert_eq!(editing(&ws, cx), None);
        assert_eq!(on_disk(name), before);
        // A wrong value stays open with the reason. Leaving it asks.
        put("detail-4", "99999", "enter", cx);
        assert_eq!(editing(&ws, cx), Some(Detail::Port));
        assert!(ws.read_with(cx, |ws, _| ws.tree.edit.as_ref().unwrap().error.is_some()));
        let (why, pane) = ("detail-error", "session-details");
        let (why, pane) = (cx.debug_bounds(why), cx.debug_bounds(pane));
        let (why, pane) = (why.expect("the reason"), pane.expect("pane"));
        assert!(
            why.bottom() > pane.top() && why.right() <= px(320.0),
            "{why:?}"
        );
        click("detail-5", cx);
        answer(&ws, "enter", cx);
        assert_eq!(editing(&ws, cx), Some(Detail::Notes));
        assert_eq!(on_disk(name), before);
        // A click on another value saves a description. Tab asks and goes on, and Shift+Tab goes back.
        cx.simulate_input("rack 4");
        click("detail-2", cx);
        assert_eq!(on_disk(name).notes.as_deref(), Some("rack 4"));
        cx.simulate_input("ops");
        cx.simulate_keystrokes("tab");
        answer(&ws, "tab enter", cx);
        assert_eq!(on_disk(name).user.as_deref(), Some("ops"));
        assert_eq!(editing(&ws, cx), Some(Detail::Port));
        cx.simulate_input("2222");
        cx.simulate_keystrokes("shift-tab");
        answer(&ws, "tab enter", cx);
        assert_eq!(on_disk(name).port, Some(2222));
        assert_eq!(editing(&ws, cx), Some(Detail::User));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // An emptied value is cleared.
        put("detail-4", "", "backspace enter", cx);
        assert_eq!(on_disk(name).port, None);
        // Protocol isn't edited here.
        click("detail-3", cx);
        assert_eq!(editing(&ws, cx), None);
        // A locked list says so and changes nothing.
        ws.update(cx, |ws, _| (ws.tree.locked, ws.banner) = (true, None));
        click("detail-1", cx);
        assert_eq!(editing(&ws, cx), None);
        assert!(ws.read_with(cx, |ws, _| ws.banner.is_some()));
        ws.update(cx, |ws, _| ws.tree.locked = false);
        // The button opens the session window.
        click("detail-more", cx);
        assert!(ws.read_with(cx, |ws, _| ws.editor.is_some()));
    }

    #[test]
    fn what_the_session_window_asks_is_asked_there() {
        in_profile("workspace::session_details::tests::asked_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by what_the_session_window_asks_is_asked_there"]
    fn asked_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        ws.update(cx, |ws, cx| ws.toggle_session_details(cx));
        let name = "imported-000";
        with(&ws, name, cx, |e| {
            e.kind = Kind::Ssh;
            e.environment = Some("PROD".into());
            e.credential = None;
        });
        let before = on_disk(name);
        // Another server for a PROD session: the window has it, with the keyboard in that field. Save asks there.
        put("detail-1", "192.0.2.99", "enter", cx);
        let ed = ws.read_with(cx, |ws, _| ws.editor.clone()).expect("open");
        let asked =
            |cx: &mut VisualTestContext| ed.read_with(cx, |e, _| e.asks_to_confirm()).join("; ");
        assert_eq!(asked(cx), "", "it presses nothing by itself");
        assert_eq!(on_disk(name), before);
        assert_eq!(editing(&ws, cx), None);
        cx.simulate_input("7");
        cx.simulate_keystrokes(crate::platform::key("cmd-enter", "ctrl-enter"));
        cx.run_until_parked();
        assert!(asked(cx).contains("192.0.2.997"), "{}", asked(cx));
        assert_eq!(on_disk(name), before);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // Closed, the keyboard is back in the list, not in a tab.
        let tree = ws.read_with(cx, |ws, _| ws.tree.focus.clone());
        assert!(cx.update(|window, _| tree.is_focused(window)));
        // Its description is nobody's risk.
        put("detail-5", "rack 4", "enter", cx);
        assert!(ws.read_with(cx, |ws, _| ws.editor.is_none()));
        assert_eq!(on_disk(name).notes.as_deref(), Some("rack 4"));
        // The session window opened with a field open doesn't bring the old value back.
        with(&ws, name, cx, |e| e.environment = None);
        put("detail-5", "rack 5", "", cx);
        cx.dispatch_action(EditSession);
        cx.run_until_parked();
        assert_eq!(on_disk(name).notes.as_deref(), Some("rack 5"));
        let ed = ws.read_with(cx, |ws, _| ws.editor.clone()).expect("open");
        let form = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
        assert_eq!(form.notes.as_deref(), Some("rack 5"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // With a saved login the window opens for another server, user or port: nothing is saved before. Its name and
        // description are edited here all the same.
        for (login, line, text) in [
            (0, "detail-1", "192.0.2.50"),
            (0, "detail-2", "bob"),
            (0, "detail-4", "2222"),
            (1, "detail-1", "192.0.2.50"),
        ] {
            with(&ws, name, cx, |e| {
                e.user = Some("ops".into());
                e.credential = (login == 0).then(|| "c-1".into());
                // A proxy login needs the built-in engine.
                e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
                e.ssh.proxy = (login == 1).then(|| myxterm_sessions::Proxy {
                    kind: myxterm_sessions::ProxyKind::Socks5,
                    host: "192.0.2.3".into(),
                    port: 1080,
                    username: None,
                    credential: Some("c-2".into()),
                });
            });
            let before = on_disk(name);
            put(line, text, "enter", cx);
            let why = ws.read_with(cx, |ws, _| ws.tree.edit.as_ref()?.error.clone());
            let ed = ws.read_with(cx, |ws, _| ws.editor.clone());
            let ed = ed.unwrap_or_else(|| panic!("{login} {line}: no window, {why:?}"));
            let filled = cx.update(|window, cx| {
                let f = window.focused(cx).is_some();
                f && ed.read(cx).focus_handle(cx).contains_focused(window, cx)
            });
            assert!(filled, "{line}: the keyboard is in the window");
            assert_eq!(on_disk(name), before, "{line}");
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
        put("detail-5", "rack 6", "enter", cx);
        assert!(ws.read_with(cx, |ws, _| ws.editor.is_none()));
        with(&ws, name, cx, |e| {
            (e.credential, e.ssh.proxy) = (None, None)
        });
        // What this version can't save as it is stays, and its name and description can be changed all the same.
        with(&ws, name, cx, |e| {
            e.user = Some("no user".into());
        });
        let odd = on_disk(name);
        put("detail-5", "still fine", "enter", cx);
        let want = Entry {
            notes: Some("still fine".into()),
            ..odd
        };
        assert_eq!(on_disk(name), want);
        // A description with line breaks, from a file: one line here. Looking at it in the field changes nothing.
        let lines = "rack 7\r\n\n  asset 17\n";
        with(&ws, name, cx, |e| e.notes = Some(lines.into()));
        let shown = value_of(&on_disk(name), Detail::Notes);
        assert_eq!(shown.as_deref(), Some("rack 7 asset 17"));
        for key in ["enter", "tab"] {
            click("detail-5", cx);
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert_eq!(on_disk(name).notes.as_deref(), Some(lines), "{key}");
        }
        click("detail-5", cx);
        cx.simulate_keystrokes("end");
        cx.simulate_input("b");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let saved = on_disk(name).notes;
        assert_eq!(saved.as_deref(), Some("rack 7 asset 17b"));
        put("detail-5", "still fine", "enter", cx);
        // F2 and then the name here: one field at a time, and none forgets the other's.
        ws.update_in(cx, |ws, window, cx| ws.start_rename(window, cx));
        cx.run_until_parked();
        cx.simulate_input("renamed");
        click("detail-0", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(on_disk("renamed").notes.as_deref(), Some("still fine"));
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
    fn each_type_has_its_own_lines() {
        let mut e = myxterm_sessions::entry("a", "192.0.2.1", Some("ops"), None);
        for (kind, can, usual) in [
            (Kind::Ssh, 5, Some("22")),
            (Kind::Mosh, 5, Some("22")),
            (Kind::Rdp, 5, Some("3389")),
            (Kind::Telnet, 4, Some("23")),
            (Kind::Vnc, 4, Some("5900")),
            (Kind::Ftp, 5, Some("21")),
            (Kind::Web, 3, None),
            (Kind::S3, 3, None),
            (Kind::Serial, 2, None),
            (Kind::Local, 2, None),
        ] {
            e.kind = kind;
            let all = lines(&e, true);
            assert_eq!(all.iter().filter(|l| l.edits.is_some()).count(), can);
            assert_eq!(all[4].usual.as_deref(), usual, "{kind:?}");
            assert!(lines(&e, false).iter().all(|l| l.edits.is_none()));
        }
        e.kind = Kind::Web;
        e.web.url = "https://192.0.2.1/ui?token=made-up#x".into();
        assert_eq!(lines(&e, true)[1].value, "https://192.0.2.1/ui");
        e.kind = Kind::S3;
        e.s3.service = S3Service::Custom;
        let all = lines(&e, true);
        assert_eq!(all.iter().filter(|l| l.edits.is_some()).count(), 5);
        assert_eq!(all[4].usual.as_deref(), Some("443"));
        // Which FTP it is; the public login has a user name that isn't the session's.
        e.kind = Kind::Ftp;
        assert_eq!(
            (&*lines(&e, true)[2].value, &*lines(&e, true)[3].value),
            ("ops", "FTPS")
        );
        e.ftp.mode = FtpMode::Plain;
        e.ftp.anonymous = true;
        let all = lines(&e, true);
        assert_eq!((&*all[2].value, &*all[3].value), ("", "FTP"));
        assert!(all[2].edits.is_none());
        e.kind = Kind::Ssh;
        e.port = Some(2222);
        assert_eq!(lines(&e, true)[4].value, "2222");
        assert_eq!(lines(&e, true)[4].usual, None);
    }
}
