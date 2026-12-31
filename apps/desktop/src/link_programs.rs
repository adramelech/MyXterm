//! "Open ssh:// links with MyXterm…" (SESS-004): makes MyXterm the program the system starts for `ssh://` and `telnet://`
//! links of other programs, and gives it back. Only here and only when it is pressed. What a link does then is
//! `link_card`; what is written where is `myxterm_links::register`.

use super::notices::Closed;
use super::*;
use myxterm_links::Scheme;

/// Who opens the links now.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Who {
    /// Not from this kind of installation.
    Never(&'static str),
    Reading,
    Nobody,
    Ours,
    Other(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Do {
    Look,
    Take,
    GiveBack,
}

struct LinkPrograms {
    who: Who,
    problem: Option<String>,
    focus: FocusHandle,
}

impl gpui::EventEmitter<Closed> for LinkPrograms {}

/// Not on the interface's thread: other programs are asked. Then who opens the links.
fn change(what: Do) -> (Who, Option<String>) {
    let done = match what {
        Do::Look => Ok(()),
        Do::Take => system::take(),
        Do::GiveBack => system::give_back(),
    };
    (system::who(), done.err())
}

#[cfg(not(target_os = "macos"))]
fn no_path() -> String {
    tr!("The path of the MyXterm program doesn't fit into a shortcut.").into()
}

#[cfg(windows)]
mod system {
    use super::*;
    use myxterm_links::register;
    use myxterm_shortcut::explorer;

    fn run(runs: &[Vec<String>]) -> std::io::Result<Vec<u8>> {
        explorer::run(
            &myxterm_elevation::shells::system_dir()?.join("reg.exe"),
            runs,
        )
    }

    fn program_of(s: Scheme) -> Option<String> {
        explorer::program_in(&run(&[register::windows_query(s)]).ok()?)
    }

    pub fn take() -> Result<(), String> {
        let own = desktop_shortcut::program()?;
        let runs = register::windows_add(&own).map_err(|_| no_path())?;
        run(&runs).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Only what is ours goes away.
    pub fn give_back() -> Result<(), String> {
        let own = desktop_shortcut::program()?;
        for (s, runs) in Scheme::ALL.into_iter().zip(register::windows_remove()) {
            if program_of(s).is_some_and(|p| explorer::same(&p, &own)) {
                run(&[runs]).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn who() -> Who {
        let own = desktop_shortcut::program().ok();
        match program_of(Scheme::Ssh) {
            None => Who::Nobody,
            Some(p) if own.is_some_and(|own| explorer::same(&p, &own)) => Who::Ours,
            Some(p) => Who::Other(p),
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use myxterm_links::mac;
    use std::path::{Path, PathBuf};

    const TERMINAL: &str = "/System/Applications/Utilities/Terminal.app";

    /// `MyXterm.app`, if this is one.
    fn own() -> Result<PathBuf, String> {
        let exe = desktop_shortcut::program()?;
        (exe.ancestors()
            .nth(3)
            .filter(|p| p.extension().is_some_and(|e| e == "app")))
        .map(Path::to_owned)
        .ok_or_else(|| tr!("Move MyXterm to the Applications folder first.").into())
    }

    fn choose(app: &Path) {
        mac::choose(app);
        // The system answers later; it may have asked the user.
        std::thread::sleep(std::time::Duration::from_millis(700));
    }

    pub fn take() -> Result<(), String> {
        choose(&own()?);
        Ok(())
    }

    /// The system knows no "nobody": back to the app that opens them on a new Mac.
    pub fn give_back() -> Result<(), String> {
        choose(Path::new(TERMINAL));
        Ok(())
    }

    pub fn who() -> Who {
        match mac::app_for(Scheme::Ssh) {
            None => Who::Nobody,
            Some(app) if own().is_ok_and(|own| own == app) => Who::Ours,
            Some(app) => Who::Other(
                app.file_stem()
                    .unwrap_or(app.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
            ),
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod system {
    use super::*;
    use myxterm_links::register;
    use myxterm_spawn_lock::RunElsewhere as _;
    use std::path::PathBuf;

    fn xdg_mime(args: &[String]) -> Result<String, String> {
        let program = crate::platform::find_program("xdg-mime").ok_or_else(|| {
            tr!("The program xdg-mime is missing: your system can't be asked. It is in the package xdg-utils.").to_owned()
        })?;
        let out = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output_elsewhere()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    fn file() -> Result<PathBuf, String> {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let data = data.or_else(|| Some(crate::platform::home_dir()?.join(".local/share")));
        data.map(|d| d.join("applications").join(register::LINUX_FILE))
            .ok_or_else(|| tr!("MyXterm can't tell where its own program is.").to_owned())
    }

    fn entry() -> Result<String, String> {
        register::linux_entry(&desktop_shortcut::program()?).map_err(|_| no_path())
    }

    pub fn take() -> Result<(), String> {
        let (at, text) = (file()?, entry()?);
        let folder = at.parent().ok_or_else(no_path)?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        std::fs::write(&at, text).map_err(|e| e.to_string())?;
        xdg_mime(&register::linux_add()).map(|_| ())
    }

    /// Without its file the choice names nothing, and the desktop takes the next program it knows.
    pub fn give_back() -> Result<(), String> {
        match std::fs::remove_file(file()?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    pub fn who() -> Who {
        match xdg_mime(&register::linux_query(Scheme::Ssh)) {
            Err(_) => Who::Nobody,
            Ok(id) if id.is_empty() => Who::Nobody,
            Ok(id) if id == register::LINUX_FILE => {
                match (
                    file().ok().and_then(|f| std::fs::read_to_string(f).ok()),
                    entry(),
                ) {
                    (None, _) => Who::Nobody,
                    (Some(there), Ok(own)) if there == own => Who::Ours,
                    _ => Who::Other(tr!("another copy of MyXterm").into()),
                }
            }
            Ok(id) => Who::Other(id),
        }
    }
}

impl LinkPrograms {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut s = LinkPrograms {
            who: Who::Reading,
            problem: None,
            focus: cx.focus_handle(),
        };
        if cfg!(windows) && myxterm_package_identity::is_packaged() {
            s.who = Who::Never(tr!(
                "Windows doesn't let the Store version open these links."
            ));
        } else if let Err(why) = desktop_shortcut::program() {
            s.who = Who::Never(why);
        } else {
            s.run(Do::Look, cx);
        }
        s
    }

    fn run(&mut self, what: Do, cx: &mut Context<Self>) {
        (self.who, self.problem) = (Who::Reading, None);
        cx.spawn(async move |sheet, cx| {
            let found = cx.background_spawn(async move { change(what) }).await;
            let _ = sheet.update(cx, |s, cx| {
                (s.who, s.problem) = found;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn press(&mut self, what: Do, window: &mut Window, cx: &mut Context<Self>) {
        // The button goes away, and with it the keyboard.
        window.focus(&self.focus, cx);
        self.run(what, cx);
    }
}

impl Render for LinkPrograms {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = match &self.who {
            Who::Never(why) => (*why).to_owned(),
            Who::Reading => tr!("Asking the system…").to_owned(),
            Who::Nobody => {
                tr!("No program opens ssh:// and telnet:// links on this computer.").to_owned()
            }
            Who::Ours => tr!("MyXterm opens ssh:// and telnet:// links.").to_owned(),
            Who::Other(name) => tr!("Another program opens these links now: {name}", name = name),
        };
        super::notices::sheet_frame(
            "link-programs-sheet",
            tr!("Open ssh:// and telnet:// links with MyXterm"),
            &self.focus,
            520.0,
        )
        .on_key_down(cx.listener(|_, ev: &KeyDownEvent, _, cx| {
            if ev.keystroke.key == "escape" {
                cx.emit(Closed);
                cx.stop_propagation();
            }
        }))
        .child(
            div()
                .debug_selector(|| "link-programs-state".into())
                .text_color(c(color::TEXT))
                .child(state),
        )
        .children(self.problem.clone().map(|p| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_color(c(color::TEXT))
                .child(icon("warning", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(p))
        }))
        .child(div().text_color(c(color::TEXT_TERTIARY)).child(tr!(
            "MyXterm shows where a link leads and connects only after you press a button there. A password in a link is never used."
        )))
        .footer(
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .gap_2()
                .child(div().flex_1())
                .when(self.who == Who::Ours, |d| {
                    d.child(
                        Workspace::button(
                            "link-programs-back",
                            "",
                            tr!(button, ctx = "links of other programs", "Don't use MyXterm"),
                            false,
                        )
                        .on_click(cx.listener(|s, _, window, cx| s.press(Do::GiveBack, window, cx))),
                    )
                })
                .child(
                    Workspace::button(
                        "link-programs-close",
                        "",
                        tr!(button, ctx = "links of other programs", "Close"),
                        false,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                )
                .when(matches!(self.who, Who::Nobody | Who::Other(_)), |d| {
                    d.child(
                        Workspace::button(
                            "link-programs-take",
                            "",
                            tr!(button, ctx = "links of other programs", "Use MyXterm"),
                            true,
                        )
                        .on_click(cx.listener(|s, _, window, cx| s.press(Do::Take, window, cx))),
                    )
                }),
        )
        .finish()
    }
}

impl Workspace {
    pub(super) fn open_link_programs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let sheet = cx.new(LinkPrograms::new);
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }
}
