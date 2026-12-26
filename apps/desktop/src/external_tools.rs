//! "External tools" (SESS-115): the user's own programs, started for the selected session with its host, port and user as
//! arguments. The sheet shows the exact command before it runs; no shell is involved and no password is given. Filling
//! in the command is `myxterm_sessions::tool`.

use super::notices::{Closed, sheet_frame};
use super::*;
use crate::app_settings::ExternalTool;
use crate::session_tree::Key;
use gpui::Role;
use myxterm_sessions::tool::{self, Problem};

const MAX: usize = 50;

fn reason(p: &Problem) -> String {
    match p {
        Problem::Empty => tr!("No program.").into(),
        Problem::Program => tr!("The program itself can't hold a variable.").into(),
        Problem::Unknown(v) => tr!("{variable} isn't a variable.", variable = v),
        Problem::Missing(v) => tr!("This session has nothing for {variable}.", variable = v),
        Problem::Unsafe(v) => tr!(
            "This session's {variable} has characters that aren't passed on.",
            variable = v
        ),
    }
}

/// The program and its arguments for `e`, or why not.
fn command(t: &ExternalTool, e: &Entry) -> Result<Vec<String>, String> {
    let words = crate::platform::editor_words(&t.command, cfg!(windows))?;
    tool::fill(&words, e).map_err(|p| reason(&p))
}

fn batch_file(path: &std::path::Path, windows: bool) -> bool {
    windows
        && path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("bat") || x.eq_ignore_ascii_case("cmd"))
}

/// The program's file: a name is looked for in the usual folders, never in the current one.
fn program(name: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(name);
    if batch_file(path, cfg!(windows)) {
        return Err(tr!(
            "“{program}” is a batch file. Windows reads the arguments of a batch file as commands, and a host name could then run something. Use a program, or a script with its interpreter: powershell -File script.ps1",
            program = name
        ));
    }
    let found = if path.is_absolute() {
        crate::platform::is_executable(path).then(|| path.to_owned())
    } else if path.components().count() == 1 {
        crate::platform::find_program(name)
    } else {
        None
    };
    found.ok_or_else(|| {
        tr!(
            "“{program}” wasn't found. Give its full path, in double quotes if it has spaces.",
            program = name
        )
    })
}

fn files(tools: &[ExternalTool]) -> Vec<Option<String>> {
    (tools.iter())
        .map(|t| {
            let words = crate::platform::editor_words(&t.command, cfg!(windows)).ok()?;
            let file = program(words.first()?).ok()?;
            Some(file.to_string_lossy().into_owned())
        })
        .collect()
}

/// Something to start from, for a list that is empty.
fn examples() -> Vec<ExternalTool> {
    let made = |name: &str, command: &str, in_tab| ExternalTool {
        name: name.into(),
        command: command.into(),
        in_tab,
    };
    let mut out = vec![made("Ping", "ping ${host}", true)]; // l10n: not-ui program names
    if cfg!(windows) {
        out.push(made("Tracert", "tracert ${host}", true)); // l10n: not-ui program names
        out.push(made(
            "WinSCP", // l10n: not-ui program names
            r#""C:\Program Files (x86)\WinSCP\WinSCP.exe" sftp://${user}@${host}:${port}/"#,
            false,
        ));
    } else {
        out.push(made("Traceroute", "traceroute ${host}", true)); // l10n: not-ui program names
        out.push(made(
            "Wireshark", // l10n: not-ui program names
            if cfg!(target_os = "macos") {
                r#"/Applications/Wireshark.app/Contents/MacOS/Wireshark -k -f "host ${host}""#
            } else {
                r#"wireshark -k -f "host ${host}""#
            },
            false,
        ));
    }
    out
}

pub(super) struct ToolsSheet {
    ws: gpui::WeakEntity<Workspace>,
    entry: Entry,
    tools: Vec<ExternalTool>,
    /// The file each one's program is, looked up when the list changes; `None`: not found.
    files: Vec<Option<String>>,
    name: Entity<TextInput>,
    command: Entity<TextInput>,
    in_tab: bool,
    editing: Option<usize>,
    problem: Option<String>,
    focus: FocusHandle,
    _subs: Vec<gpui::Subscription>,
}

impl gpui::EventEmitter<Closed> for ToolsSheet {}

impl ToolsSheet {
    fn new(
        ws: &Workspace,
        me: gpui::WeakEntity<Workspace>,
        entry: Entry,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx
            .new(|cx| TextInput::new(tr!("Name of the tool, e.g. Wireshark"), "", cx).max_len(60));
        let command = cx.new(|cx| {
            let label = tr!("Program and arguments, e.g. ping {host}", host = "${host}");
            TextInput::new(&label, "", cx).mono().max_len(2000)
        });
        let subs = [&name, &command]
            .map(|f| {
                cx.subscribe(
                    f,
                    |v: &mut Self, _, _: &crate::text_input::InputEvent, cx| {
                        v.problem = None;
                        cx.notify();
                    },
                )
            })
            .into();
        ToolsSheet {
            ws: me,
            entry,
            tools: ws.external_tools.clone(),
            files: files(&ws.external_tools),
            name,
            command,
            in_tab: false,
            editing: None,
            problem: None,
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let tools = self.tools.clone();
        self.files = files(&tools);
        let _ = self.ws.update(cx, |ws, _| {
            ws.external_tools = tools;
            ws.save_settings();
        });
        cx.notify();
    }

    fn typed(&self, cx: &App) -> ExternalTool {
        ExternalTool {
            name: self.name.read(cx).text().trim().to_owned(),
            command: self.command.read(cx).text().trim().to_owned(),
            in_tab: self.in_tab,
        }
    }

    fn fill_fields(&mut self, t: &ExternalTool, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |f, cx| f.set_text(&t.name, cx));
        self.command.update(cx, |f, cx| f.set_text(&t.command, cx));
        self.in_tab = t.in_tab;
        window.focus(&self.command.focus_handle(cx), cx);
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut t = self.typed(cx);
        // What is wrong whatever the session: a field this one lacks is no reason.
        let words = crate::platform::editor_words(&t.command, cfg!(windows));
        self.problem = match words.map(|w| tool::fill(&w, &self.entry)) {
            Err(e) => Some(e),
            Ok(Err(p @ (Problem::Empty | Problem::Program | Problem::Unknown(_)))) => {
                Some(reason(&p))
            }
            Ok(_) if self.editing.is_none() && self.tools.len() >= MAX => {
                Some(tr!("There are {n} tools, the most there can be.", n = MAX))
            }
            Ok(_) => None,
        };
        if self.problem.is_some() {
            return cx.notify();
        }
        if t.name.is_empty() {
            t.name = t.command.chars().take(40).collect();
        }
        match self.editing.take() {
            Some(i) if i < self.tools.len() => self.tools[i] = t,
            _ => self.tools.push(t),
        }
        self.fill_fields(&ExternalTool::default(), window, cx);
        window.focus(&self.name.focus_handle(cx), cx);
        self.save(cx);
    }

    fn run(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tools.get(i).cloned() else {
            return;
        };
        // The program would go to the host in our place, so the same question comes first (TEAM-001).
        if let Err(why) = crate::connect::team_settled(&self.entry) {
            self.problem = Some(why);
            return cx.notify();
        }
        let started = command(&t, &self.entry).and_then(|words| {
            let program = program(&words[0])?;
            let args = words[1..].to_vec();
            if t.in_tab {
                let cmd = Command {
                    program: Some(program.to_string_lossy().into_owned()),
                    args,
                    working_directory: crate::platform::home_dir(),
                    ..Default::default()
                };
                let shell = format!("{} · {}", t.name, self.entry.name);
                // The sheet closes first and gives the keyboard back; then the tab takes it.
                let ws = self.ws.clone();
                window.defer(cx, move |window, cx| {
                    let _ = ws.update(cx, |ws, cx| {
                        ws.open_terminal(cmd, Identity::Local { shell }, None, window, cx);
                    });
                });
                return Ok(());
            }
            let mut c = std::process::Command::new(&program);
            c.args(args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            if let Some(home) = crate::platform::home_dir() {
                c.current_dir(home);
            }
            match myxterm_spawn_lock::SpawnAlone::spawn_alone(&mut c) {
                Ok(mut child) => {
                    // Taken note of when it ends, so it doesn't stay as a zombie.
                    std::thread::spawn(move || child.wait());
                    Ok(())
                }
                Err(e) => Err(tr!(
                    "Couldn't start “{program}”: {e}",
                    program = program.display(),
                    e = e
                )),
            }
        });
        match started {
            Ok(()) => cx.emit(Closed),
            Err(why) => {
                self.problem = Some(why);
                cx.notify();
            }
        }
    }

    fn row(&self, i: usize, t: &ExternalTool, cx: &Context<Self>) -> gpui::AnyElement {
        // The file that will run, not only the name that was typed.
        let command = command(t, &self.entry).map(|mut words| {
            if let Some(Some(file)) = self.files.get(i) {
                words[0] = file.clone();
            }
            words
        });
        let ready = command.is_ok();
        let run = tr!("Run “{name}”", name = t.name);
        let edit = super::own_rules::edit_label(&t.name);
        let remove = super::own_rules::remove_label(&t.name);
        div()
            .id(("tool-row", i))
            .role(Role::ListItem)
            .aria_label(t.name.clone())
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(size::R_MD))
            .when(self.editing == Some(i), |d| d.bg(c(color::SELECTED)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_color(c(color::TEXT))
                            .child(t.name.clone()),
                    )
                    .child(div().text_size(px(size::UI_SECONDARY)).map(|d| {
                        match &command {
                            Ok(words) => d
                                .font_family(theme::MONO_FONT)
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(tool::shown(words)),
                            Err(why) => d.text_color(c(color::WARN)).child(why.clone()),
                        }
                    })),
            )
            .children(
                [
                    ("tool-edit", "pencil", edit),
                    ("tool-remove", "close", remove),
                ]
                .map(|(id, glyph, label)| {
                    focusable_flat(div().id((id, i)))
                        .debug_selector(move || format!("{id}-{i}"))
                        .role(Role::Button)
                        .aria_label(label)
                        .flex_none()
                        .p_1()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .child(icon(glyph, 14.0, color::TEXT_SECONDARY))
                        .on_click(cx.listener(move |v, _, window, cx| {
                            if id == "tool-edit" {
                                v.editing = Some(i);
                                let t = v.tools[i].clone();
                                v.fill_fields(&t, window, cx);
                            } else {
                                v.tools.remove(i);
                                v.editing = None;
                                window.focus(&v.name.focus_handle(cx), cx);
                                v.save(cx);
                            }
                        }))
                }),
            )
            .child(
                Workspace::button_kind(
                    ("tool-run", i),
                    "",
                    tr!(button, ctx = "external tools", "Run"),
                    ButtonKind::Secondary,
                )
                .aria_label(run)
                .debug_selector(move || format!("tool-run-{i}"))
                .when(!ready, |d| d.opacity(0.5))
                .on_click(cx.listener(move |v, _, window, cx| v.run(i, window, cx))),
            )
            .into_any_element()
    }
}

impl Render for ToolsSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = (self.tools.iter().enumerate())
            .map(|(i, t)| self.row(i, t, cx))
            .collect();
        let typed = self.typed(cx);
        let preview = (!typed.command.is_empty()).then(|| command(&typed, &self.entry));
        let env = (self.entry.environment.as_deref()).filter(|e| !e.trim().is_empty());
        let examples = self.tools.is_empty().then(|| {
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(tr!("For example:")),
                )
                .children(examples().into_iter().enumerate().map(|(i, t)| {
                    Workspace::button_kind(
                        ("tool-example", i),
                        "",
                        t.name.clone(),
                        ButtonKind::Ghost,
                    )
                    .on_click(cx.listener(move |v, _, window, cx| v.fill_fields(&t, window, cx)))
                }))
        });
        sheet_frame("external-tools", tr!("External tools"), &self.focus, 640.0)
            .on_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => cx.emit(Closed),
                    "enter"
                        if [&v.name, &v.command]
                            .iter()
                            .any(|f| f.focus_handle(cx).is_focused(window)) =>
                    {
                        v.add(window, cx)
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c(color::TEXT))
                            .child(format!("{} · {}", self.entry.name, self.entry.label())),
                    )
                    .children(env.map(|e| super::env_plate(e, true))),
            )
            .children((!rows.is_empty()).then(|| {
                crate::page_scroll::block("tools-list-bar", div().w_full().min_h_0().flex().flex_col(), div()
                    .id("tools-list")
                    .role(Role::List)
                    .min_h_0()
                    .max_h(px(260.0))
                    .overflow_y_scroll()
.pr(px(crate::page_scroll::ROOM))
                    .flex()
                    .flex_col()
                    .children(rows))
            }))
            .child(div().flex_none().text_color(c(color::TEXT_SECONDARY)).child(tr!(
                "A program of yours, started on this computer for the selected session. These are filled in: {variables}. Passwords are never passed on.",
                variables = tool::VARIABLES.join("  ")
            )))
            .children(examples)
            .child(div().flex_none().child(self.name.clone()))
            .child(div().flex_none().child(self.command.clone()))
            .children(preview.map(|p| {
                div().text_size(px(size::UI_SECONDARY)).map(|d| match p {
                    Ok(words) => d
                        .font_family(theme::MONO_FONT)
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(tool::shown(&words)),
                    Err(why) => d.text_color(c(color::WARN)).child(why),
                })
            }))
            .children(self.problem.clone().map(|p| {
                div()
                    .debug_selector(|| "tools-problem".into())
                    .text_color(c(color::ERROR))
                    .child(p)
            }))
            .footer(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        Workspace::button(
                            "tool-in-tab",
                            if self.in_tab { "check" } else { "" },
                            tr!("Show it in a terminal tab"),
                            false,
                        )
                        .debug_selector(|| "tool-in-tab".into())
                        .aria_selected(self.in_tab)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.in_tab = !v.in_tab;
                            cx.notify();
                        })),
                    )
                    .child(div().flex_1())
                    .child(
                        Workspace::button(
                            "tools-close",
                            "",
                            tr!(ctx = "external tools", "Close"),
                            false,
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    )
                    .child(
                        Workspace::button(
                            "tool-add",
                            "",
                            if self.editing.is_some() {
                                tr!(ctx = "external tools", "Change")
                            } else {
                                tr!(ctx = "external tools", "Add")
                            },
                            true,
                        )
                        .debug_selector(|| "tool-add".into())
                        .on_click(cx.listener(|v, _, window, cx| v.add(window, cx))),
                    ),
            )
            .finish()
    }
}

impl Workspace {
    /// The session the user means: the one in front, else where the tree stands.
    /// The session in front, else the one selected in the list.
    pub(super) fn tools_for(&self, window: &Window) -> Option<Entry> {
        let in_tree = match &self.tree.cursor {
            Some(Key::Session(id) | Key::Favorite(id) | Key::LocalSaved(id)) => {
                self.entry_by_id(id).cloned()
            }
            _ => None,
        };
        (self.tabs.get(self.active_in(window)))
            .and_then(|t| self.tab_session(t))
            .and_then(|id| self.entry_by_id(&id).cloned())
            .or(in_tree)
    }

    pub(super) fn open_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.tools_for(window) {
            Some(e) => self.open_tools_for(e, window, cx),
            None => self.push_hint(
                tr!("Select a session in the list, or open one, first.").into(),
                cx,
            ),
        }
    }

    pub(super) fn open_tools_for(
        &mut self,
        entry: Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        let me = cx.weak_entity();
        let sheet = cx.new(|cx| ToolsSheet::new(self, me, entry, cx));
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }
}

#[cfg(test)]
#[path = "external_tools_tests.rs"]
mod tests;
