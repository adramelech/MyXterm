//! "Own command history per local tab" (discussion #473; TAB_HISTORY_473_R1). Off by default.
//!
//! Every plain or saved local shell gets a random name; its history file is `<data folder>/shell-history/<name>`. The
//! name is kept with the tab ([`myxterm_sessions::workspaces::SavedPane::history`]), so a workspace or the last session
//! opens each tab with its own commands. The shell itself reads and writes the file: bash by `HISTFILE`, zsh and tcsh
//! only with the lines of [`ZSH_LINES`] or [`TCSH_LINES`] in their rc file, which take [`VAR`]. MyXterm never opens it.
//! Nothing is deleted by itself, only by the button in Settings.

use super::*;
use myxterm_sessions::workspaces::is_history_id;
use myxterm_terminal::Command;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// The setting's id (settings_page.rs): a policy that locks it turns it off, never on.
pub(crate) const SETTING: &str = "tab_history";

/// The tab's history file, for the lines in the user's rc file.
const VAR: &str = "MYXTERM_HISTORY";

/// Measured (TAB_HISTORY_473_R1 row 20): only the tab's own shell writes the file, a shell inside it keeps its own.
pub(super) const ZSH_LINES: &str = "if [ -n \"$MYXTERM_HISTORY\" ]; then HISTFILE=$MYXTERM_HISTORY; HISTSIZE=10000; SAVEHIST=10000; fi\nunset MYXTERM_HISTORY\n";
/// tcsh saves nothing without `savehist` (row 13).
pub(super) const TCSH_LINES: &str = "if ($?MYXTERM_HISTORY) then\n  if (\"$MYXTERM_HISTORY\" != \"\") then\n    set savehist = (10000 merge)\n    set histfile = \"$MYXTERM_HISTORY\"\n  endif\n  unsetenv MYXTERM_HISTORY\nendif\n";

/// The setting works here: Git Bash and the rest on Windows are not verified (review, "smaller first step"), and the App
/// Store edition has no local tabs.
pub(super) const HERE: bool = cfg!(unix) && !crate::edition::STORE;

#[derive(Default)]
struct State {
    /// The folder of the files; `None`: off, or it can't be used.
    dir: Option<PathBuf>,
    /// The names of the running shells: one file never has two of them.
    live: Vec<Weak<str>>,
    /// The name the next pane had when it was saved ([`next`]).
    next: Option<String>,
    /// Why the folder can't be used.
    problem: Option<String>,
    /// How many files hold commands; `None` until counted.
    files: Option<usize>,
    /// The Delete button was pressed once.
    asking: bool,
}

impl gpui::Global for State {}

/// The pane made next is a saved one with this history name (`None` once it is made).
pub(super) fn next(name: Option<&str>, cx: &mut App) {
    if name.is_some() || cx.has_global::<State>() {
        cx.default_global::<State>().next = name.map(str::to_owned);
    }
}

/// Gives a local shell its history file. `keep`: the name it had before a restart in the same pane.
pub(crate) fn give(cmd: &mut Command, keep: Option<Rc<str>>, cx: &mut App) -> Option<Rc<str>> {
    let name = cx.has_global::<State>().then(|| {
        let st = cx.global_mut::<State>();
        let next = st.next.take();
        st.dir.as_ref()?;
        st.live.retain(|n| n.strong_count() > 0);
        if keep.is_some() {
            return keep;
        }
        let taken = |n: &str| {
            st.live
                .iter()
                .any(|l| l.upgrade().is_some_and(|l| *l == *n))
        };
        let name: Rc<str> = next
            .filter(|n| is_history_id(n) && !taken(n))
            .or_else(new_name)?
            .into();
        st.live.push(Rc::downgrade(&name));
        Some(name)
    });
    let name = name.flatten();
    let file = name
        .as_ref()
        .and_then(|n| Some(cx.global::<State>().dir.as_ref()?.join(&**n)));
    let ours = myxterm_sessions::data_dir().map(|d| d.join(FOLDER));
    set_env(cmd, file.as_deref(), ours.as_deref(), |k| {
        std::env::var_os(k)
    });
    name
}

const FOLDER: &str = "shell-history";

fn new_name() -> Option<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).ok()?;
    Some(b.iter().map(|b| format!("{b:02x}")).collect())
}

/// The variables of a local shell. Without a file of its own, what MyXterm itself inherited from one of its tabs is
/// taken back: the new shell must not write into that tab's file.
fn set_env(
    cmd: &mut Command,
    file: Option<&Path>,
    ours: Option<&Path>,
    inherited: impl Fn(&str) -> Option<std::ffi::OsString>,
) {
    let shell = (cmd.program.as_deref())
        .and_then(|p| Path::new(p).file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bash = matches!(shell.as_str(), "bash" | "rbash");
    let mut set = |k: &str, v: String| {
        cmd.env.retain(|(n, _)| n != k);
        cmd.env.push((k.to_owned(), v));
    };
    let file = file.and_then(Path::to_str);
    if let Some(file) = file {
        set(VAR, file.to_owned());
    } else if inherited(VAR).is_some() {
        set(VAR, String::new());
    }
    if bash && let Some(file) = file {
        set("HISTFILE", file.to_owned());
    } else if let (Some(h), Some(ours)) = (inherited("HISTFILE"), ours)
        && Path::new(&h).starts_with(ours)
    {
        let usual = match shell.as_str() {
            _ if bash => ".bash_history",
            "zsh" => ".zsh_history",
            _ => return set("HISTFILE", String::new()),
        };
        let usual = inherited("HOME").map(|home| Path::new(&home).join(usual));
        set(
            "HISTFILE",
            usual
                .and_then(|p| p.into_os_string().into_string().ok())
                .unwrap_or_default(),
        );
    }
}

/// Makes the folder, for this user only.
fn prepare(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)?;
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(std::io::Error::other("not a folder"));
    }
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// The history files with something in them: regular files with a name of ours, nothing else in the folder.
fn files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let list = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        list => list?,
    };
    let mut out = Vec::new();
    for e in list {
        let e = e?;
        let ours = e.file_name().to_str().is_some_and(is_history_id);
        // Not followed: a link is not a file here.
        if ours && e.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            out.push(e.path());
        }
    }
    Ok(out)
}

impl Workspace {
    /// The setting as it holds: a policy lock keeps it off.
    fn tab_history_on(&self) -> bool {
        HERE && self.tab_history && settings_page::Policy::current().lock_of(SETTING).is_none()
    }

    /// Follows the setting: the folder is made and the files are counted in the background. The tabs opened meanwhile
    /// have their file already; the shell writes it when it ends. Off: only counted, so Settings can offer to delete them.
    pub(super) fn sync_tab_history(&mut self, cx: &mut Context<Self>) {
        if !HERE {
            return;
        }
        let on = self.tab_history_on();
        let dir = myxterm_sessions::data_dir().map(|d| d.join(FOLDER));
        let st = cx.default_global::<State>();
        st.dir = dir.clone().filter(|_| on);
        st.problem = None;
        st.asking = false;
        let Some(dir) = dir else { return };
        self.tab_history_task(
            cx,
            move || {
                if on {
                    prepare(&dir)?;
                }
                files(&dir).map(|f| f.len())
            },
            |ws, e, cx| {
                let text = tr!(
                    "Local tabs keep the shared command history: the folder for their own can\u{2019}t be used ({e}).",
                    e = e
                );
                let st = cx.default_global::<State>();
                st.dir = None;
                st.problem = Some(text.clone());
                ws.banner = Some(text);
            },
        );
    }

    fn tab_history_task(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> std::io::Result<usize> + Send + 'static,
        failed: impl FnOnce(&mut Self, std::io::Error, &mut Context<Self>) + 'static,
    ) {
        let work = cx.background_spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |ws, cx| {
                match done {
                    Ok(n) => cx.default_global::<State>().files = Some(n),
                    Err(e) => failed(ws, e, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete_tab_histories(&mut self, cx: &mut Context<Self>) {
        cx.default_global::<State>().asking = false;
        let Some(dir) = myxterm_sessions::data_dir().map(|d| d.join(FOLDER)) else {
            return;
        };
        self.tab_history_task(
            cx,
            move || {
                for f in files(&dir)? {
                    std::fs::remove_file(f)?;
                }
                files(&dir).map(|f| f.len())
            },
            |ws, e, _| {
                ws.banner = Some(tr!(
                    "The saved histories couldn\u{2019}t all be deleted: {e}",
                    e = e
                ));
            },
        );
        cx.notify();
    }

    /// The switch, the lines for zsh and tcsh, and the files on disk with their Delete button.
    pub(super) fn tab_history_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let on = self.tab_history_on();
        let (problem, files, asking) = cx
            .try_global::<State>()
            .map(|s| (s.problem.clone(), s.files.unwrap_or(0), s.asking))
            .unwrap_or_default();
        let note = |text: String, tone| {
            div()
                .max_w(px(260.0))
                .text_size(px(size::CAPTION))
                .text_color(c(tone))
                .child(text)
        };
        let copy = |id, label, lines: &'static str, cx: &mut Context<Self>| {
            Workspace::button(id, "copy", label, false)
                .h(px(26.0))
                .on_click(cx.listener(move |ws, _, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(lines.into()));
                    ws.banner = Some(if lines == ZSH_LINES {
                        tr!("Copied. Paste the lines at the end of ~/.zshrc, then open a new tab.")
                            .to_owned()
                    } else {
                        tr!("Copied. Paste the lines at the end of ~/.tcshrc, then open a new tab.")
                            .to_owned()
                    });
                    cx.notify();
                }))
        };
        let row = || div().flex().flex_wrap().items_center().gap_2();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.switch(
                "set-tab-history",
                on,
                enabled && HERE,
                cx,
                |ws, _, cx| {
                    ws.tab_history = !ws.tab_history;
                    ws.sync_tab_history(cx);
                    ws.save_settings();
                    cx.notify();
                },
            ))
            .when(!HERE, |d| {
                d.child(note(tr!("Not on Windows yet.").to_owned(), color::TEXT_SECONDARY))
            })
            .when(on, |d| {
                d.child(
                    row()
                        .child(copy("tab-history-zsh", tr!("Copy lines for zsh"), ZSH_LINES, cx))
                        .child(copy("tab-history-tcsh", tr!("Copy lines for tcsh"), TCSH_LINES, cx)),
                )
            })
            .when_some(problem, |d, text| d.child(note(text, color::ERROR)))
            .when(files > 0, |d| {
                let text = if asking {
                    trn!(n = files, one = "Delete the commands of {n} tab? A tab that is open writes its own again when it closes.", other = "Delete the commands of {n} tabs? A tab that is open writes its own again when it closes."
                    )
                } else {
                    trn!(n = files, one = "{n} tab has saved commands.", other = "{n} tabs have saved commands.")
                };
                let d = d.child(note(text, color::TEXT_SECONDARY));
                let ask = |to: bool| {
                    move |_: &mut Workspace, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Workspace>| {
                        cx.default_global::<State>().asking = to;
                        cx.notify();
                    }
                };
                d.child(if asking {
                    row()
                        .child(
                            Workspace::button_kind(
                                "tab-history-delete-now",
                                "trash",
                                tr!(button, ctx = "saved histories", "Delete"),
                                ButtonKind::Danger,
                            )
                            .h(px(26.0))
                            .on_click(cx.listener(|ws, _, _, cx| ws.delete_tab_histories(cx))),
                        )
                        .child(
                            Workspace::button("tab-history-keep", "close", tr!(button, ctx = "settings", "Cancel"), false)
                                .h(px(26.0))
                                .on_click(cx.listener(ask(false))),
                        )
                } else {
                    row().child(
                        Workspace::button(
                            "tab-history-delete",
                            "trash",
                            tr!(button, "Delete saved histories\u{2026}"),
                            false,
                        )
                        .h(px(26.0))
                        .on_click(cx.listener(ask(true))),
                    )
                })
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(cmd: &Command, k: &str) -> Option<String> {
        cmd.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    }

    /// Review M6 and F10: `HISTFILE` only for bash, and a tab never inherits the file of the tab MyXterm was started
    /// from.
    #[test]
    fn only_bash_gets_histfile_and_nothing_is_inherited() {
        let ours = Path::new("/data/shell-history");
        let file = ours.join("0123456789abcdef0123456789abcdef");
        let run = |program: &str, file: Option<&Path>, inherited: bool| {
            let mut cmd = Command {
                program: Some(program.into()),
                ..Default::default()
            };
            set_env(&mut cmd, file, Some(ours), |k| match k {
                "HOME" => Some("/home/u".into()),
                _ if inherited => Some(ours.join("of-another-tab").into_os_string()),
                _ => None,
            });
            (env(&cmd, VAR), env(&cmd, "HISTFILE"))
        };
        let own = Some(file.to_str().unwrap().to_string());
        let usual = |name: &str| Path::new("/home/u").join(name).to_str().map(String::from);
        assert_eq!(
            run("/bin/bash", Some(&file), true),
            (own.clone(), own.clone())
        );
        for other in ["/bin/zsh", "/bin/tcsh", "/usr/bin/fish", "/opt/mybash/run"] {
            assert_eq!(
                run(other, Some(&file), false),
                (own.clone(), None),
                "{other}"
            );
        }
        let blank = Some(String::new());
        assert_eq!(run("/bin/bash", None, false), (None, None));
        assert_eq!(
            run("/bin/bash", None, true),
            (blank.clone(), usual(".bash_history"))
        );
        assert_eq!(
            run("/bin/zsh", Some(&file), true),
            (own, usual(".zsh_history"))
        );
        assert_eq!(run("/bin/tcsh", None, true), (blank.clone(), blank));
    }

    /// One file never has two running shells (proposal rule 6); a closed tab's name can be used again.
    #[gpui::test]
    fn a_name_belongs_to_one_running_shell(cx: &mut gpui::TestAppContext) {
        let id = "0123456789abcdef0123456789abcdef";
        cx.update(|cx| {
            let give = |cx: &mut App| give(&mut Command::default(), None, cx);
            next(Some(id), cx);
            assert_eq!(give(cx), None, "off");
            cx.default_global::<State>().dir = Some("/data/shell-history".into());
            next(Some(id), cx);
            let a = give(cx).expect("a name");
            assert_eq!(&*a, id);
            next(Some(id), cx);
            let b = give(cx).expect("a name");
            assert!(is_history_id(&b) && b != a);
            next(Some("../../.bashrc"), cx);
            assert!(is_history_id(&give(cx).expect("a name")));
            let kept = super::give(&mut Command::default(), Some(a.clone()), cx);
            assert_eq!(kept, Some(a.clone()), "the same pane after a restart");
            drop((a, kept));
            next(Some(id), cx);
            assert_eq!(give(cx).as_deref(), Some(id));
        });
    }

    /// Review M4: the button takes files with our names and commands in them, nothing else.
    #[test]
    fn only_our_own_files_are_counted() {
        let d = std::env::temp_dir().join(format!("myxterm-hist-{}", new_name().unwrap()));
        assert!(files(&d).unwrap().is_empty());
        prepare(&d).unwrap();
        let name = |c: char| d.join(c.to_string().repeat(32));
        std::fs::write(name('a'), "ls\n").unwrap();
        std::fs::write(name('b'), "").unwrap();
        std::fs::write(d.join("notes.txt"), "mine").unwrap();
        std::fs::create_dir(name('c')).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(d.join("notes.txt"), name('d')).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&d).unwrap().permissions(),
            );
            assert_eq!(mode & 0o777, 0o700);
        }
        assert_eq!(files(&d).unwrap(), [name('a')]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "starts a shell: this edition has no local terminal"
    )]
    fn a_saved_tab_comes_back_with_its_own_history() {
        hosts_ui_tests::in_profile("workspace::tab_history::tests::saved_tab_child");
    }

    /// The name is saved with the tab, comes back with it, and a second copy of the tab gets another one. Off: none.
    #[cfg(unix)]
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_saved_tab_comes_back_with_its_own_history"]
    fn saved_tab_child(cx: &mut gpui::TestAppContext) {
        let (ws, cx) = hosts_ui_tests::open(cx, 1);
        cx.executor().allow_parking();
        let start = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
            let cmd = Command {
                program: Some("/bin/cat".into()),
                ..Default::default()
            };
            let shell = "cat".to_string();
            ws.open_terminal(cmd, Identity::Local { shell }, None, window, cx);
        };
        let saved = |ws: &Workspace, cx: &App| ws.snapshot(false, cx);
        let names = |ws: &Workspace, cx: &App| -> Vec<Option<String>> {
            let w = saved(ws, cx);
            let panes = w.tabs.iter().flat_map(|t| &t.panes);
            panes.map(|p| p.history.clone()).collect()
        };
        let first = ws.update_in(cx, |ws, window, cx| {
            start(ws, window, cx);
            assert!(names(ws, cx).iter().all(Option::is_none), "off by default");
            ws.tab_history = true;
            ws.sync_tab_history(cx);
            start(ws, window, cx);
            let now = names(ws, cx);
            assert!(now.last().unwrap().as_deref().is_some_and(is_history_id));
            now.last().unwrap().clone()
        });
        let mut w = ws.read_with(cx, |ws, cx| saved(ws, cx));
        w.tabs.drain(..w.tabs.len() - 1);
        // As the user's own shell, but one that reads no start file of this computer.
        let reopen = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
            next(w.tabs[0].panes[0].history.as_deref(), cx);
            start(ws, window, cx);
            names(ws, cx).pop().unwrap()
        };
        let second = ws.update_in(cx, reopen);
        assert!(
            second.is_some() && second != first,
            "the first one still runs"
        );
        ws.update_in(cx, |ws, window, cx| {
            let all = (0..ws.tabs.len()).collect();
            ws.close_now(all, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(ws.update_in(cx, reopen), first);
        // A waiting tab keeps the name until it starts.
        ws.update_in(cx, |ws, window, cx| {
            ws.add_cold_tabs(&w, false, false, window, cx);
            assert_eq!(names(ws, cx).pop().unwrap(), first);
        });
    }

    /// Review M8: the real bash on a real terminal. Closing the tab writes the commands to the tab's file, for this
    /// user only, and the next shell with that file has them.
    #[cfg(unix)]
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "starts a shell: this edition has no local terminal"
    )]
    fn bash_keeps_the_commands_of_a_closed_tab() {
        use std::time::{Duration, Instant};
        let Some(bash) = ["/bin/bash", "/usr/bin/bash"]
            .into_iter()
            .find(|p| Path::new(p).exists())
        else {
            return;
        };
        let home = std::env::temp_dir().join(format!("myxterm-hist-{}", new_name().unwrap()));
        let dir = home.join("my data").join(FOLDER);
        prepare(&dir).unwrap();
        let file = dir.join(new_name().unwrap());
        let until = |what: &str, ok: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !ok() {
                assert!(t.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let run = |line: &str, shows: &str| {
            let mut cmd = Command {
                program: Some(bash.into()),
                args: vec!["-l".into()],
                env: vec![("HOME".into(), home.to_str().unwrap().into())],
                ..Default::default()
            };
            set_env(&mut cmd, Some(&file), None, |_| None);
            let size = myxterm_terminal::Size {
                cols: 100,
                rows: 30,
                cell_width: 8,
                cell_height: 16,
            };
            let s = myxterm_terminal::Session::spawn(&cmd, size, |_| {}).unwrap();
            s.write(format!("{line}\r").into_bytes());
            until(shows, &|| s.transcript().contains(shows));
        };
        let saved = || std::fs::read_to_string(&file).unwrap_or_default();
        run("echo o$((1))ne", "o1ne");
        until("written when the tab closes", &|| {
            saved().contains("echo o$((1))ne")
        });
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&file).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        run(
            "history | sed 's/one/x/;s/o\\$((1))ne/found/'",
            "echo found",
        );
        // The second shell writes its commands as it ends, too: the folder goes away after that.
        until("the second shell has ended", &|| {
            saved().contains("history | sed")
        });
        assert!(!home.join(".bash_history").exists());
        until("cleaned up", &|| {
            std::fs::remove_dir_all(&home).is_ok() || !home.exists()
        });
    }
}
