//! "Add many sessions" (SESS-117): a list of hosts and ranges, typed or pasted, becomes sessions of one kind in one
//! folder. Every row is shown before anything is saved. Reading the list is `myxterm_sessions::bulk`.

use super::notices::{Closed, sheet_frame};
use super::*;
use crate::session_tree::Key;
use gpui::{Role, uniform_list};
use myxterm_sessions::bulk::{self, Parsed, Why};

const KINDS: [Kind; 5] = [Kind::Ssh, Kind::Mosh, Kind::Telnet, Kind::Rdp, Kind::Vnc];

fn reason(why: Why) -> &'static str {
    match why {
        Why::Host => tr!("not a host name or address"),
        Why::User => tr!("the user name can't be used"),
        Why::Port => tr!("the port isn't a number from 1 to 65535"),
        Why::Range => tr!("the range can't be read"),
        Why::Names => tr!("there are more names than hosts, or fewer"),
        Why::TooMany => tr!("too many: the list ends here"),
    }
}

/// `DC-East / Firewalls`, as folders are written elsewhere.
fn folder_of(text: &str) -> Result<Vec<String>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    text.split('/')
        .map(myxterm_sessions::validate_folder_name)
        .collect()
}

pub(super) struct AddMany {
    ws: gpui::WeakEntity<Workspace>,
    list: Entity<TextInput>,
    folder: Entity<TextInput>,
    user: Entity<TextInput>,
    /// The session the tree stood on: its settings may be taken for all.
    model: Option<Entry>,
    like_model: bool,
    kind: Kind,
    env: Option<String>,
    parsed: Parsed,
    entries: Vec<Entry>,
    known: usize,
    problem: Option<String>,
    focus: FocusHandle,
    _subs: Vec<gpui::Subscription>,
}

impl gpui::EventEmitter<Closed> for AddMany {}

impl AddMany {
    fn new(
        ws: &Workspace,
        me: gpui::WeakEntity<Workspace>,
        folder: Vec<String>,
        model: Option<Entry>,
        cx: &mut Context<Self>,
    ) -> Self {
        // A folder where every session has one environment: the new ones belong to it too.
        let env = (ws.store.as_ref())
            .filter(|_| !folder.is_empty())
            .and_then(|s| {
                let mut envs = (s.entries().iter())
                    .filter(|e| e.folder == folder)
                    .map(|e| e.environment.clone());
                let first = envs.next()?;
                envs.all(|e| e == first).then_some(first)?
            });
        let mut field = |label: &str, value: &str, mono: bool| {
            let f = cx.new(|cx| {
                let f = TextInput::new(label, value, cx);
                if mono { f.mono() } else { f }
            });
            let sub = cx.subscribe(
                &f,
                |v: &mut Self, _, _: &crate::text_input::InputEvent, cx| {
                    v.read(cx);
                },
            );
            (f, sub)
        };
        let (list, a) = field(
            tr!("Hosts, e.g. core1, admin@core2:2222, 10.0.0.1-20, sw-[01-24]"),
            "",
            true,
        );
        let (folder, b) = field(
            tr!("Folder, e.g. DC-East / Firewalls"),
            &folder.join(" / "),
            false,
        );
        let (user, d) = field(tr!("User name for all, if it isn't in the list"), "", false);
        AddMany {
            ws: me,
            list,
            folder,
            user,
            model,
            like_model: false,
            kind: Kind::Ssh,
            env,
            parsed: Parsed::default(),
            entries: Vec::new(),
            known: 0,
            problem: None,
            focus: cx.focus_handle(),
            _subs: vec![a, b, d],
        }
    }

    /// The sessions the fields stand for now.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.parsed = bulk::parse(&self.list.read(cx).text());
        let user = self.user.read(cx).text().trim().to_owned();
        let folder = folder_of(&self.folder.read(cx).text());
        self.problem = folder.as_ref().err().cloned();
        let mut model = match self.model.clone().filter(|_| self.like_model) {
            Some(m) => m,
            None => Entry {
                kind: self.kind,
                environment: self.env.clone(),
                user: (!user.is_empty()).then_some(user),
                ..Default::default()
            },
        };
        model.folder = folder.unwrap_or_default();
        self.entries = bulk::entries(&self.parsed.items, &model);
        self.known = (self.ws.upgrade()).map_or(0, |ws| match ws.read(cx).store.as_ref() {
            Some(s) => bulk::drop_known(&mut self.entries, s.entries()),
            None => 0,
        });
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        self.read(cx);
        if self.entries.is_empty() || self.problem.is_some() {
            return;
        }
        let entries = self.entries.clone();
        let saved = (self.ws).update(cx, |ws, cx| {
            let r = (ws.store.as_mut())
                .ok_or_else(|| tr!("Saved sessions are unavailable.").to_owned())?
                .import(entries)
                .map_err(|e| tr!("Couldn't save the sessions: {e}", e = e))?;
            ws.push_toast(
                trn!(
                    ctx = "import result",
                    n = r.0,
                    one = "{n} session added",
                    other = "{n} sessions added"
                ),
                cx,
            );
            cx.notify();
            Ok::<_, String>(())
        });
        match saved {
            Ok(Err(e)) => {
                self.problem = Some(e);
                cx.notify();
            }
            _ => cx.emit(Closed),
        }
    }

    fn choice(
        &self,
        id: impl Into<gpui::ElementId>,
        label: String,
        on: bool,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Self) + 'static,
    ) -> gpui::AnyElement {
        let id = id.into();
        let shown = format!("{id}");
        focusable_flat(div().id(id))
            .debug_selector(move || shown)
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_selected(on)
            .h(px(24.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .border_1()
            .map(|d| match on {
                true => d
                    .bg(c(color::SELECTED))
                    .border_color(c(color::ACCENT))
                    .text_color(c(color::TEXT)),
                false => d
                    .border_color(c(color::BORDER))
                    .text_color(c(color::TEXT_SECONDARY))
                    .hover(|s| s.text_color(c(color::TEXT))),
            })
            .child(label)
            .on_click(cx.listener(move |v, _, _, cx| {
                set(v);
                v.read(cx);
            }))
            .into_any_element()
    }

    fn row(e: &Entry) -> gpui::Div {
        let mut target = String::new();
        if let Some(u) = &e.user {
            target = format!("{u}@");
        }
        target += &e.host;
        if let Some(p) = e.port {
            target = if e.host.contains(':') {
                format!("[{target}]:{p}")
            } else {
                format!("{target}:{p}")
            };
        }
        div()
            .h(px(24.0))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .child(
                div()
                    .w(px(200.0))
                    .flex_none()
                    .truncate()
                    .text_color(c(color::TEXT))
                    .child(e.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(target),
            )
    }
}

impl Render for AddMany {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.entries.len();
        let line = || div().flex().flex_none().flex_wrap().gap_1();
        let mut choices = Vec::new();
        if let Some(m) = &self.model {
            let label = tr!("Settings and sign-in of “{name}”", name = m.name);
            choices.push(line().child(self.choice(
                "add-many-like",
                label,
                self.like_model,
                cx,
                |v| v.like_model = !v.like_model,
            )));
        }
        if !self.like_model {
            let kinds: Vec<_> = KINDS
                .into_iter()
                .filter(|k| crate::edition::has_kind(crate::edition::STORE, *k))
                .map(|k| {
                    self.choice(
                        k.name(),
                        k.name().to_owned(),
                        k == self.kind,
                        cx,
                        move |v| {
                            v.kind = k;
                        },
                    )
                })
                .collect();
            choices.push(line().children(kinds));
            let labels = myxterm_sessions::env_labels::installed();
            let envs: Vec<Option<String>> = [None, Some("prod"), Some("staging"), Some("lab")]
                .map(|e| e.map(str::to_owned))
                .into_iter()
                .chain(labels.labels().iter().map(|l| Some(l.name.clone())))
                .collect();
            let envs: Vec<_> = (envs.into_iter().enumerate())
                .map(|(i, env)| {
                    let label = env.as_deref().map_or_else(
                        || tr!("No environment").to_owned(),
                        crate::workspace::env_label,
                    );
                    let on = env == self.env;
                    self.choice(("add-many-env", i), label, on, cx, move |v| {
                        v.env = env.clone();
                    })
                })
                .collect();
            choices.push(line().children(envs));
        }
        let problems = self.parsed.problems.len();
        let bad = (self.parsed.problems.iter().take(3)).map(|(part, why)| {
            div()
                .truncate()
                .text_color(c(color::WARN))
                .child(format!("{part}: {}", reason(*why)))
        });
        let more = (problems > 3).then(|| {
            div().text_color(c(color::WARN)).child(trn!(
                n = problems - 3,
                one = "and {n} more that can't be read",
                other = "and {n} more that can't be read"
            ))
        });
        let known = (self.known > 0).then(|| {
            div().text_color(c(color::TEXT_SECONDARY)).child(trn!(
                n = self.known,
                one = "{n} is saved already and stays as it is",
                other = "{n} are saved already and stay as they are"
            ))
        });
        let rows = (n > 0).then(|| {
            crate::page_scroll::rows(
                "add-many-rows-bar",
                div().w_full().flex_none().flex().flex_col(),
                uniform_list(
                    "add-many-rows",
                    n,
                    cx.processor(|v: &mut Self, range: std::ops::Range<usize>, _, _| {
                        (v.entries.get(range).unwrap_or_default().iter())
                            .map(Self::row)
                            .collect::<Vec<_>>()
                    }),
                )
                .h(px(24.0 * n.min(8) as f32))
                .flex_none()
                .rounded(px(size::R_MD))
                .bg(c(color::APP)),
            )
        });
        sheet_frame("add-many", tr!("Add many sessions"), &self.focus, 640.0)
            .on_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => cx.emit(Closed),
                    "enter"
                        if [&v.list, &v.folder, &v.user]
                            .iter()
                            .any(|f| f.focus_handle(cx).is_focused(window)) =>
                    {
                        v.add(cx)
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(div().flex_none().text_color(c(color::TEXT_SECONDARY)).child(tr!(
                "Type or paste a list. Ranges such as 10.0.0.1-20, 10.0.0.0/28 and sw-[01-24] become one session each. A name goes before the host: edge-[1-3]=192.0.2.[1-3]."
            )))
            .child(self.list.clone())
            .child(self.folder.clone())
            .children((!self.like_model).then(|| self.user.clone()))
            .children(choices)
            .children(bad)
            .children(more)
            .children(known)
            .children(rows)
            .children(self.problem.clone().map(|p| {
                div()
                    .debug_selector(|| "add-many-problem".into())
                    .text_color(c(color::ERROR))
                    .child(p)
            }))
            .footer(
                div()
                    .flex()
                    .flex_none()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        Workspace::button(
                            "add-many-close",
                            "",
                            tr!(ctx = "add many sessions", "Cancel"),
                            false,
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    )
                    .child(
                        Workspace::button_kind(
                            "add-many-add",
                            "",
                            tr!(ctx = "add many sessions", "Add {n}", n = n),
                            ButtonKind::Primary,
                        )
                        .debug_selector(|| "add-many-add".into())
                        .when(n == 0 || self.problem.is_some(), |d| d.opacity(0.5))
                        .on_click(cx.listener(|v, _, _, cx| v.add(cx))),
                    ),
            )
            .finish()
    }
}

impl Workspace {
    /// Into `folder`, or where the tree stands.
    pub(super) fn open_add_many(
        &mut self,
        folder: Option<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = match (&folder, &self.tree.cursor) {
            (None, Some(Key::Session(id) | Key::Favorite(id))) => {
                (self.store.as_ref()).and_then(|s| s.get(id)).cloned()
            }
            _ => None,
        };
        let folder = folder.unwrap_or_else(|| match (&on, &self.tree.cursor) {
            (Some(e), _) => e.folder.clone(),
            (None, Some(Key::Folder(p))) => p.clone(),
            _ => Vec::new(),
        });
        let model = on.filter(|e| bulk::fits(e.kind));
        let me = cx.weak_entity();
        let sheet = cx.new(|cx| AddMany::new(self, me, folder, model, cx));
        let focus = sheet.read(cx).list.focus_handle(cx);
        self.open_sheet(sheet, &focus, window, cx);
    }
}

#[cfg(all(test, target_os = "macos"))]
impl Workspace {
    pub(super) fn open_add_many_for_picture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        let folder = vec!["DC-East".to_owned(), "Switching".to_owned()];
        let sheet = cx.new(|cx| AddMany::new(self, me, folder, None, cx));
        let list = "core-[1-2]=192.0.2.[1-2], admin@bastion:2222 sw-[01-24].example.org 10.0.0.9-3";
        (sheet.read(cx).list.clone()).update(cx, |i, cx| i.set_text(list, cx));
        let focus = sheet.read(cx).list.focus_handle(cx);
        self.open_sheet(sheet, &focus, w, cx);
    }
}

#[cfg(test)]
#[path = "add_many_tests.rs"]
mod tests;
