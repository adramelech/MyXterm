//! "Open folders in MyXterm…" (APP-109): the entry in the right-click menu of Windows' Explorer, added and removed here
//! and never by itself, and the command that opens a folder on every system. What a start with `--folder` does is
//! `crate::cli`; the entry itself is `myxterm_shortcut::explorer`.

use super::notices::Closed;
use super::*;
use myxterm_shortcut::explorer;
use std::path::PathBuf;

/// What Explorer's menu has now.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Entry {
    /// Not on this system, or not from this kind of installation.
    Never(&'static str),
    Reading,
    Absent,
    /// It starts this MyXterm.
    Ours,
    /// It starts another program: a MyXterm that was moved, or a second one.
    Other(String),
}

struct FolderMenuSheet {
    entry: Entry,
    problem: Option<String>,
    focus: FocusHandle,
}

impl gpui::EventEmitter<Closed> for FolderMenuSheet {}

#[cfg(windows)]
fn reg() -> std::io::Result<PathBuf> {
    Ok(myxterm_elevation::shells::system_dir()?.join("reg.exe"))
}

/// Runs `runs` of `reg.exe`, if any, and tells what the menu has then.
#[cfg(windows)]
fn change(runs: Vec<Vec<String>>) -> (Entry, Option<String>) {
    let done = reg().and_then(|r| explorer::run(&r, &runs));
    let problem = done.err().map(|e| e.to_string());
    let found = (reg()
        .and_then(|r| explorer::run(&r, &[explorer::query()]))
        .ok())
    .and_then(|p| explorer::program_in(&p));
    let own = std::env::current_exe().map(plain);
    let entry = match found {
        None => Entry::Absent,
        Some(f) if own.is_ok_and(|own| explorer::same(&f, &own)) => Entry::Ours,
        Some(f) => Entry::Other(f),
    };
    (entry, problem)
}

#[cfg(not(windows))]
fn change(_: Vec<Vec<String>>) -> (Entry, Option<String>) {
    (Entry::Absent, None)
}

/// Without the `\\?\` Windows may put before a path.
fn plain(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|t| t.strip_prefix(r"\\?\")) {
        Some(t) if !t.starts_with("UNC") => t.into(),
        _ => p,
    }
}

impl FolderMenuSheet {
    fn new(cx: &mut Context<Self>) -> Self {
        let entry = if !cfg!(windows) {
            Entry::Never(tr!(
                "Your file manager can start this command for a folder, if it lets you add commands of your own."
            ))
        } else if myxterm_package_identity::is_packaged() {
            Entry::Never(tr!(
                "Windows doesn't let the Store version add an entry to the menu of a folder."
            ))
        } else {
            Entry::Reading
        };
        let mut sheet = FolderMenuSheet {
            entry,
            problem: None,
            focus: cx.focus_handle(),
        };
        if sheet.entry == Entry::Reading {
            sheet.apply(Vec::new(), cx);
        }
        sheet
    }

    fn apply(&mut self, runs: Vec<Vec<String>>, cx: &mut Context<Self>) {
        self.entry = Entry::Reading;
        self.problem = None;
        cx.spawn(async move |sheet, cx| {
            let (entry, problem) = cx.background_spawn(async move { change(runs) }).await;
            let _ = sheet.update(cx, |s, cx| {
                (s.entry, s.problem) = (entry, problem);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let label = tr!(ctx = "Explorer's menu", "Open in MyXterm");
        let runs = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|p| {
                explorer::add(&plain(p), label).map_err(|_| {
                    tr!("The path of the MyXterm program doesn't fit into a shortcut.").to_owned()
                })
            });
        match runs {
            Ok(runs) => self.apply(runs, cx),
            Err(why) => {
                self.problem = Some(why);
                cx.notify();
            }
        }
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.apply(explorer::remove(), cx);
    }
}

impl Render for FolderMenuSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = match &self.entry {
            Entry::Never(why) => (*why).to_owned(),
            Entry::Reading => tr!("Looking at the menu…").to_owned(),
            Entry::Absent => tr!(
                "Explorer can have “Open in MyXterm” in the right-click menu of folders and drives. Windows 11 shows it under “Show more options”."
            )
            .to_owned(),
            Entry::Ours => tr!(
                "Explorer has “Open in MyXterm” in the right-click menu of folders and drives. Windows 11 shows it under “Show more options”."
            )
            .to_owned(),
            Entry::Other(at) => tr!(
                "Explorer's menu has “Open in MyXterm”, but it starts another program: {path}",
                path = at
            ),
        };
        let add = match &self.entry {
            Entry::Absent => Some(tr!("Add to Explorer's menu")),
            Entry::Other(_) => Some(tr!("Start this MyXterm instead")),
            _ => None,
        };
        let remove = matches!(self.entry, Entry::Ours | Entry::Other(_));
        // l10n: not-ui the command itself
        let command = format!("myxterm {} <folder>", explorer::OPTION);
        super::notices::sheet_frame(
            "folder-menu-sheet",
            tr!("Open folders in MyXterm"),
            &self.focus,
            520.0,
        )
        .on_key_down(cx.listener(|_, ev: &KeyDownEvent, _, cx| {
            if ev.keystroke.key == "escape" {
                cx.emit(Closed);
                cx.stop_propagation();
            }
        }))
        .child(div().text_color(c(color::TEXT)).child(state))
        .children(self.problem.clone().map(|p| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_color(c(color::TEXT))
                .child(icon("warning", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(p))
        }))
        .child(
            div()
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT))
                .child(command),
        )
        .child(div().text_color(c(color::TEXT_TERTIARY)).child(tr!(
            "It opens a new MyXterm window with a local terminal in that folder."
        )))
        .footer(
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .gap_2()
                .child(div().flex_1())
                .when(remove, |d| {
                    d.child(
                        Workspace::button(
                            "folder-menu-remove",
                            "",
                            tr!("Remove from the menu"),
                            false,
                        )
                        .on_click(cx.listener(|s, _, window, cx| s.remove(window, cx))),
                    )
                })
                .child(
                    Workspace::button(
                        "folder-menu-close",
                        "",
                        tr!(button, ctx = "typing keys", "Close"),
                        false,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                )
                .when_some(add, |d, label| {
                    d.child(
                        Workspace::button("folder-menu-add", "", label, true)
                            .on_click(cx.listener(|s, _, window, cx| s.add(window, cx))),
                    )
                }),
        )
        .finish()
    }
}

impl Workspace {
    pub(super) fn open_folder_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let sheet = cx.new(FolderMenuSheet::new);
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }

    /// `--folder`: a local terminal there, or what to say.
    pub(super) fn open_asked_folder(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        // Explorer's entry says "C:\Folder\."; the parts leave the dot out.
        let dir: PathBuf = crate::platform::from_start(folder).components().collect();
        if !dir.is_dir() {
            let shown: String = folder.chars().take(200).collect();
            return Err(tr!("There is no folder “{path}”.", path = shown));
        }
        let shell = shell_name();
        self.open_terminal(
            local_command(Some(dir)),
            Identity::Local { shell },
            None,
            window,
            cx,
        );
        Ok(())
    }

    /// Explorer's menu as it is on Windows once the entry is there.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn folder_menu_for_picture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let sheet = cx.new(|cx| {
            let mut s = FolderMenuSheet::new(cx);
            s.entry = Entry::Other(r"D:\Tools\MyXterm 0.1.5\MyXterm.exe".into());
            s
        });
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, w, cx);
    }
}
