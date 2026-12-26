//! "Open as administrator" (issue #360, ADR-0015 step 3): starts `myxterm-admin-shell.exe`, a separate elevated
//! window with one local shell, through the Windows consent prompt. Pure decisions here, tested on every OS; the one
//! Windows call is `myxterm_elevation::launch::run_as_admin`.
//!
//! - **Only on a direct user gesture** (review M6): the two menu rows, "Open as administrator" in a local tab's menu
//!   and "New terminal as administrator" in the New-tab menus. A [`Gesture`] can only be made from those rows, and
//!   [`launch`] takes one. Restore, presets, paste-to-connect, Run on N and command-line arguments have no way to
//!   make one. A refusal is reported once, calmly; nothing retries. While one prompt is open, another request is
//!   ignored.
//! - **Off the UI thread** (M7): the prompt blocks until the user answers, so the call runs on its own thread with
//!   the window as owner, and the result comes back as a toast.
//! - **Only from a safe install** (M3): offered when the program folder can't be changed by non-administrators
//!   (MSI under Program Files, the Microsoft Store package under WindowsApps). Portable, plain zip and Scoop copies
//!   show why instead of a prompt. The folder is checked again right before the launch, and a third time by the
//!   elevated program itself.
//! - **The shell** comes from the fixed list (`myxterm_elevation::shells`), matched by name only; the elevated side
//!   finds the program itself. A PowerShell 7 that isn't in Program Files becomes Windows PowerShell.
//! - Windows only: the rows are hidden on macOS and Linux (`sudo` in a terminal there).

use myxterm_elevation::folder::Refusal;
use myxterm_elevation::launch::Launch;
use myxterm_elevation::shells::AdminShell;
use myxterm_l10n::tr;
use myxterm_update::target::InstallKind;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The elevated program's file name, beside `myxterm.exe`.
pub const PROGRAM: &str = "myxterm-admin-shell.exe";

/// Whether the rows are offered, and if not, why (shown greyed with the row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Ready,
    Explain(&'static str),
}

impl Offer {
    /// The menu row's state: `Ok` enabled, `Err(reason)` greyed with the reason.
    pub fn row(self) -> Result<(), &'static str> {
        match self {
            Offer::Ready => Ok(()),
            Offer::Explain(why) => Err(why),
        }
    }
}

/// Why a copy outside a protected folder offers no prompt.
pub fn writable_text() -> &'static str {
    tr!(
        safety,
        "Administrator shells need a MyXterm that is installed on the Windows drive, with the MSI installer or from the Microsoft Store. This copy's folder can be changed without administrator rights, so a file planted there could run as administrator."
    )
}

/// A Microsoft Store package made without the elevated program (`msix.ps1 -WithoutAdminShell`).
pub fn store_text() -> &'static str {
    tr!("Administrator shells are not available in the Microsoft Store version yet.")
}

/// The elevated program is not beside MyXterm.
pub fn missing_text() -> &'static str {
    tr!(
        "The administrator shell program is missing from MyXterm's folder. Reinstall MyXterm to use it."
    )
}

/// The decision, from what was found: `None` hides the rows (not Windows). `helper` is the folder check of the
/// elevated program beside MyXterm, `None` when the file isn't there.
pub fn offer(
    windows: bool,
    kind: &InstallKind,
    helper: Option<&Result<PathBuf, Refusal>>,
) -> Option<Offer> {
    if !windows {
        return None;
    }
    Some(match kind {
        InstallKind::WindowsPortable { .. }
        | InstallKind::WindowsZip { .. }
        | InstallKind::Scoop { .. } => Offer::Explain(writable_text()),
        _ => match helper {
            None if *kind == InstallKind::MicrosoftStore => Offer::Explain(store_text()),
            None => Offer::Explain(missing_text()),
            Some(Err(_)) => Offer::Explain(writable_text()),
            Some(Ok(_)) => Offer::Ready,
        },
    })
}

/// The elevated program's path: beside this executable.
pub fn program_path() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(PROGRAM))
}

/// This copy's offer, found once per run (a few file and permission reads, the first time a menu is built; nothing
/// off Windows). The launch checks the folder again, so a stale answer can't start anything.
pub fn current() -> Option<Offer> {
    static OFFER: OnceLock<Option<Offer>> = OnceLock::new();
    *OFFER.get_or_init(|| {
        if !cfg!(windows) {
            return None;
        }
        let kind = crate::updates::install_kind();
        let helper = program_path()
            .filter(|p| p.is_file())
            .map(|p| myxterm_elevation::folder::check_program(&p));
        if let Some(Err(why)) = &helper {
            eprintln!("myxterm: administrator shells not offered: {why}"); // l10n: not-ui log text
        }
        offer(true, &kind, helper.as_ref())
    })
}

/// Where a request came from: only the two menu rows exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    TabMenu,
    NewTabMenu,
}

/// A direct user gesture: proof that the request came from one of the two menu rows. Only [`Gesture::from_action`]
/// makes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gesture(Origin);

impl Gesture {
    /// The gesture behind a menu row's action; `None` for every other action.
    pub fn from_action(a: crate::tab_menu::Action) -> Option<Gesture> {
        match a {
            crate::tab_menu::Action::OpenAsAdmin => Some(Gesture(Origin::TabMenu)),
            crate::tab_menu::Action::NewAsAdmin => Some(Gesture(Origin::NewTabMenu)),
            _ => None,
        }
    }
}

/// The shell to ask for: the wanted one when the elevated side will find it, else Windows PowerShell.
pub fn effective_shell(wanted: AdminShell, installed: impl Fn(AdminShell) -> bool) -> AdminShell {
    if wanted == AdminShell::WindowsPowerShell || installed(wanted) {
        wanted
    } else {
        AdminShell::WindowsPowerShell
    }
}

/// What a request came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Started(AdminShell),
    /// Not offered (the folder check failed right before the launch, or this copy doesn't offer it).
    Refused(&'static str),
    /// The user declined the consent prompt.
    Cancelled,
    /// Windows refused (error code).
    Failed(i32),
    /// Another prompt is still open: this request did nothing.
    Busy,
}

impl Outcome {
    fn from_launch(l: Launch, shell: AdminShell) -> Outcome {
        match l {
            Launch::Started => Outcome::Started(shell),
            Launch::Cancelled => Outcome::Cancelled,
            Launch::Failed(e) => Outcome::Failed(e),
        }
    }
}

/// The toast for an outcome (calm: a refusal is the user's choice, not an error).
pub fn outcome_text(o: &Outcome) -> String {
    match o {
        Outcome::Started(shell) => tr!(
            "{shell} opened as administrator in its own window.",
            shell = shell.name()
        ),
        Outcome::Refused(why) => (*why).to_string(),
        Outcome::Cancelled => {
            tr!("No administrator shell was opened: Windows asked, and the answer was no.").into()
        }
        Outcome::Failed(code) => tr!(
            "Windows did not open the administrator shell (error {code}).",
            code = code
        ),
        Outcome::Busy => tr!("Windows is already asking about an administrator shell.").into(),
    }
}

/// A prompt is open (one at a time).
static PENDING: AtomicBool = AtomicBool::new(false);

/// Opens `wanted` as administrator for a user gesture: checks again, then asks Windows on its own thread. The answer
/// arrives once through the returned channel; nothing retries it.
pub fn launch(
    gesture: Gesture,
    wanted: AdminShell,
    owner: isize,
) -> futures::channel::oneshot::Receiver<Outcome> {
    let _ = gesture;
    let (tx, rx) = futures::channel::oneshot::channel();
    if PENDING.swap(true, Ordering::AcqRel) {
        let _ = tx.send(Outcome::Busy);
        return rx;
    }
    let started = std::thread::Builder::new()
        .name("myxterm-runas".into()) // l10n: not-ui thread name
        .spawn(move || {
            let outcome = run(wanted, owner);
            PENDING.store(false, Ordering::Release);
            let _ = tx.send(outcome);
        });
    if started.is_err() {
        PENDING.store(false, Ordering::Release);
    }
    rx
}

/// The launch itself (blocks on the consent prompt).
fn run(wanted: AdminShell, owner: isize) -> Outcome {
    match current() {
        Some(Offer::Ready) => {}
        Some(Offer::Explain(why)) => return Outcome::Refused(why),
        None => return Outcome::Refused(missing_text()),
    }
    let Some(program) = program_path().filter(|p| p.is_file()) else {
        return Outcome::Refused(missing_text());
    };
    // Review M1: the path that passed is the path started: the resolved one, never a junction that could be
    // pointed elsewhere between the check and the prompt.
    let checked = match myxterm_elevation::folder::check_program(&program) {
        Ok(real) => real,
        Err(why) => {
            eprintln!("myxterm: administrator shell refused: {why}"); // l10n: not-ui log text
            return Outcome::Refused(writable_text());
        }
    };
    let shell = effective_shell(wanted, |s| {
        myxterm_elevation::shells::locate(s).is_ok_and(|p| p.is_some())
    });
    Outcome::from_launch(
        myxterm_elevation::launch::run_as_admin(&checked, shell.id(), owner),
        shell,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab_menu::Action;
    use std::path::{Path, PathBuf};

    fn ok() -> Result<PathBuf, Refusal> {
        Ok(PathBuf::from(
            r"C:\Program Files\MyXterm\myxterm-admin-shell.exe",
        ))
    }

    /// Install-kind gating: MSI and the Store package (any install whose folder passes) are offered; portable, zip and
    /// Scoop explain; a missing program says so; a failed folder check explains; macOS and Linux hide the rows.
    #[test]
    fn the_offer_follows_the_install() {
        let pass = ok();
        let fail: Result<PathBuf, Refusal> = Err(Refusal::Writable {
            path: PathBuf::from(r"C:\x"),
            sid: "S-1-5-32-545".into(),
            mask: 2,
        });
        assert_eq!(
            offer(true, &InstallKind::WindowsMsi, Some(&pass)),
            Some(Offer::Ready)
        );
        assert_eq!(
            offer(true, &InstallKind::WindowsReadOnly, Some(&pass)),
            Some(Offer::Ready)
        );
        assert_eq!(
            offer(true, &InstallKind::WindowsMsi, Some(&fail)),
            Some(Offer::Explain(writable_text()))
        );
        assert_eq!(
            offer(true, &InstallKind::WindowsMsi, None),
            Some(Offer::Explain(missing_text()))
        );
        for kind in [
            InstallKind::WindowsPortable {
                dir: PathBuf::from(r"E:\MyXterm"),
            },
            InstallKind::WindowsZip {
                dir: PathBuf::from(r"C:\Users\u\Downloads\MyXterm"),
            },
            InstallKind::Scoop {
                app: "myxterm".into(),
            },
        ] {
            assert_eq!(
                offer(true, &kind, Some(&pass)),
                Some(Offer::Explain(writable_text())),
                "{kind:?}: an explanation, never a prompt, even when the folder happens to pass"
            );
        }
        // The Store package is judged like the MSI: by its folder, never by its kind alone.
        for (helper, want) in [
            (Some(&pass), Offer::Ready),
            (Some(&fail), Offer::Explain(writable_text())),
            (None, Offer::Explain(store_text())),
        ] {
            assert_eq!(
                offer(true, &InstallKind::MicrosoftStore, helper),
                Some(want)
            );
        }
        for kind in [
            InstallKind::WindowsMsi,
            InstallKind::Deb,
            InstallKind::MacNotMovable,
        ] {
            assert_eq!(offer(false, &kind, Some(&pass)), None, "hidden off Windows");
        }
        assert_eq!(Offer::Ready.row(), Ok(()));
        assert_eq!(Offer::Explain("x").row(), Err("x"));
    }

    /// Gesture only: the two rows make a gesture, no other menu action does.
    #[test]
    fn only_the_two_rows_are_gestures() {
        assert_eq!(
            Gesture::from_action(Action::OpenAsAdmin),
            Some(Gesture(Origin::TabMenu))
        );
        assert_eq!(
            Gesture::from_action(Action::NewAsAdmin),
            Some(Gesture(Origin::NewTabMenu))
        );
        for a in [
            Action::NewLocal,
            Action::Duplicate,
            Action::Reconnect,
            Action::ConnectTab,
            Action::ReopenClosed,
            Action::OpenSaved(0),
            Action::SplitRight,
            Action::Connect,
            Action::NewSession,
        ] {
            assert_eq!(Gesture::from_action(a), None, "{a:?}");
        }
    }

    /// Gesture only, in the code: `launch` is called from the menu dispatch alone, with a gesture made from the
    /// action, and the elevated program is started nowhere else. Restore, presets, paste-to-connect, Run on N and the
    /// command line can't reach it; nothing calls it in a loop or again after an answer.
    #[test]
    fn the_launch_is_reached_only_from_the_menu() {
        let src = |f: &str| {
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(f))
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut callers = Vec::new();
        let mut runas = Vec::new();
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).expect("src").flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().is_none_or(|x| x != "rs") {
                    continue;
                }
                let all = std::fs::read_to_string(&p).expect("read");
                // Code only: this test's own strings don't count.
                let text = all
                    .split("#[cfg(test)]\nmod tests")
                    .next()
                    .unwrap_or_default();
                let name = p
                    .strip_prefix(&dir)
                    .expect("under src")
                    .to_string_lossy()
                    .into_owned();
                if text.contains("admin_launch::launch(") {
                    callers.push(name.clone());
                }
                // Review S9: no other way to name it. Outside this file, `admin_launch::launch` only appears as a
                // direct call: a `use` of it (plain, in a list, renamed, through a glob) or a function pointer to it
                // fails, so the one spelled call site above is the only way in.
                if name != "admin_launch.rs" && text.contains("admin_launch") {
                    let flat: String = text.split_whitespace().collect();
                    let path = "admin_launch::launch";
                    for (at, _) in flat.match_indices(path) {
                        let next = flat[at + path.len()..].chars().next();
                        let call_or_longer =
                            next.is_some_and(|c| c == '(' || c == '_' || c.is_alphanumeric());
                        assert!(call_or_longer, "{name}: `{path}` named but not called");
                    }
                    for bad in ["admin_launch::*", "admin_launch::{"] {
                        assert!(
                            !flat.contains(bad),
                            "{name}: `{bad}` imports from admin_launch"
                        );
                    }
                }
                if text.contains("run_as_admin(") {
                    runas.push(name);
                }
            }
        }
        assert_eq!(callers, ["tab_menu_view.rs"]);
        assert_eq!(runas, ["admin_launch.rs"]);
        let view = src("tab_menu_view.rs").expect("tab_menu_view.rs");
        let n = view.matches("admin_launch::launch(").count();
        assert_eq!(n, 1, "one call site");
        assert!(view.contains("admin_launch::Gesture::from_action(action)"));
        let me = src("admin_launch.rs").expect("admin_launch.rs");
        let code = me.split("#[cfg(test)]\nmod tests").next().expect("code");
        assert_eq!(
            code.matches("run_as_admin(").count(),
            1,
            "asked once per gesture"
        );
        // Review M1: what is started is what the folder check returned.
        assert_eq!(code.matches("run_as_admin(&checked,").count(), 1);
        for banned in ["loop {", "while ", "retry"] {
            assert!(!code.contains(banned), "{banned}");
        }
    }

    #[test]
    fn a_missing_powershell_7_falls_back_to_windows_powershell() {
        assert_eq!(
            effective_shell(AdminShell::Pwsh, |_| true),
            AdminShell::Pwsh
        );
        assert_eq!(
            effective_shell(AdminShell::Pwsh, |_| false),
            AdminShell::WindowsPowerShell
        );
        assert_eq!(
            effective_shell(AdminShell::Cmd, |_| false),
            AdminShell::WindowsPowerShell
        );
        assert_eq!(
            effective_shell(AdminShell::WindowsPowerShell, |_| false),
            AdminShell::WindowsPowerShell
        );
    }

    /// A refused prompt is reported calmly, once.
    #[test]
    fn outcomes_read_calmly() {
        assert!(outcome_text(&Outcome::Cancelled).contains("answer was no"));
        assert!(outcome_text(&Outcome::Failed(5)).contains("error 5"));
        assert!(outcome_text(&Outcome::Started(AdminShell::Cmd)).contains("Command Prompt"));
        assert_eq!(outcome_text(&Outcome::Refused("why")), "why");
        assert_eq!(
            Outcome::from_launch(Launch::Cancelled, AdminShell::Cmd),
            Outcome::Cancelled
        );
        assert_eq!(
            Outcome::from_launch(Launch::Started, AdminShell::Pwsh),
            Outcome::Started(AdminShell::Pwsh)
        );
    }

    #[test]
    fn the_program_sits_beside_myxterm() {
        let p = program_path().expect("beside the test binary");
        assert_eq!(p.file_name().and_then(|n| n.to_str()), Some(PROGRAM));
        assert_eq!(
            p.parent(),
            std::env::current_exe()
                .ok()
                .as_deref()
                .and_then(Path::parent)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn nothing_is_offered_or_launched_off_windows() {
        assert_eq!(current(), None);
    }
}
