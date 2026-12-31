//! `myxterm-admin-shell.exe` (issue #360, ADR-0015 decision B): a separate, minimal program that MyXterm starts with
//! the Windows consent prompt ("Open as administrator") to show one local shell with administrator rights in its own
//! window. It is never a tab of the normal window: there, any program of the same user could type into the elevated
//! shell through MyXterm's window (ADR-0015, "Why not A").
//!
//! What it contains: a terminal view and ConPTY ([`view`]), nothing else. No saved sessions, vault, SSH, RDP, VNC,
//! tunnels, updater, importers, plugins, file transfer or network crates (`tests/deps.rs` fails the build if the
//! dependency graph pulls one in). It reads none of MyXterm's own profile data (no session store, settings, themes,
//! logs or crash reports) and writes no file.
//!
//! What the shell gets: a fresh environment built from the machine environment and the account's identity, never the
//! inherited one ([`myxterm_elevation::env`]); PowerShell with `-NoProfile`, Command Prompt with `/D` (no AutoRun)
//! ([`myxterm_elevation::shells::AdminShell::args`]); the shell's resolved, checked path, quoted
//! ([`start::quoted_program`]).
//!
//! What it does not protect against (ADR-0015 Decision and amendment 3):
//! - In admin-approval mode it is as strong as Windows' own "Run as administrator", not stronger: PowerShell loads
//!   PSReadLine at start, and other modules on use, from the user's own module folder, which any program of the user
//!   can write.
//! - Any program of the user can start this program and cause a consent prompt for it.
//! - It is unsigned in 0.1.4: the consent prompt says "Unknown publisher".
//! - Fallback glyphs come from Windows' system font collection, which includes fonts installed for the user only (to
//!   be replaced by a `System32\Fonts`-only collection).
//!
//! What it accepts: exactly one argument, a shell id from the fixed list (`powershell`, `cmd`, `pwsh`). It finds the
//! shell itself in system locations, never through `PATH` or the environment ([`myxterm_elevation::shells`]).
//!
//! What it checks before it shows anything ([`start::decide`]): the argument, that the process really is elevated,
//! that its own folder can't be changed by non-administrators ([`myxterm_elevation::folder`]; the launcher checked
//! too, this is the second check ADR-0015 asks for), that the shell is installed, and that the shell's folder passes
//! the same check. A failure shows a message and ends the program. There is no switch that skips a check: tests
//! exercise the library, never the shipped binary in a "test mode" (review P10, M9).
//!
//! Text is English in 0.1.4: the UI translations are a desktop-app-only crate, and reading the app's language
//! setting would mean reading the user profile.

#![forbid(unsafe_code)]

pub mod paste;
pub mod start;
#[cfg(any(windows, target_os = "macos"))]
pub mod view;

use std::process::ExitCode;

/// The program's entry: Windows runs the checks and the window; elsewhere it says so and exits non-zero.
pub fn main_entry() -> ExitCode {
    #[cfg(windows)]
    {
        windows_main()
    }
    #[cfg(not(windows))]
    {
        eprintln!(
            "myxterm-admin-shell runs on Windows only (MyXterm's \"Open as administrator\"). On macOS and Linux, use sudo in a terminal."
        );
        ExitCode::from(2)
    }
}

#[cfg(windows)]
fn windows_main() -> ExitCode {
    use myxterm_elevation::{env, folder, launch, shells};
    use start::{Facts, PRODUCT, decide};

    // First: libraries loaded from now on come from System32 only.
    if let Err(e) = launch::harden_dll_search() {
        launch::tell(
            PRODUCT,
            &format!("Windows refused the safe library search ({e}). Nothing was started."),
        );
        return ExitCode::from(2);
    }
    // Second, before any thread exists: the inherited environment goes; the shell gets the machine environment and
    // the account's own values only (review M4).
    if let Err(e) = env::clean_process_env() {
        launch::tell(
            PRODUCT,
            &format!(
                "The administrator shell's environment could not be built ({e}). Nothing was started."
            ),
        );
        return ExitCode::from(2);
    }
    // Review S1: this program's own working folder is System32 too.
    if let Ok(sys) = shells::system_dir() {
        let _ = std::env::set_current_dir(sys);
    }
    let args = shells::parse_args(std::env::args_os().skip(1));
    let shell = match &args {
        shells::Args::Shell(s) => Some(*s),
        shells::Args::Refused(_) => None,
    };
    let own_folder = std::env::current_exe()
        .map_err(|e| folder::Refusal::Unreadable {
            path: std::path::PathBuf::new(),
            error: e.to_string(),
        })
        .and_then(|exe| folder::check_program(&exe));
    let shell_path = shell.map(shells::locate);
    let shell_folder = match &shell_path {
        Some(Ok(Some(p))) => Some(folder::check_program(p)),
        _ => None,
    };
    let plan = match decide(Facts {
        args,
        token: myxterm_elevation::this_process(),
        own_folder,
        shell_path,
        shell_folder,
    }) {
        Ok(plan) => plan,
        Err(stop) => {
            launch::tell(PRODUCT, &stop.message());
            return ExitCode::from(2);
        }
    };
    let account = myxterm_elevation::this_account().ok();
    let labels = view::Labels {
        title: start::window_title(plan.shell, account.as_deref()),
        strip: start::strip_text(plan.shell, account.as_deref()),
        ended: start::ended_text(plan.shell),
        high_contrast: launch::high_contrast(),
    };
    // The working folder of every elevated console: System32. No profile script or AutoRun command (ADR-0015).
    let command = myxterm_terminal::Command {
        // Quoted (review M2): the PTY layer passes this to CreateProcessW as the start of the command line.
        program: Some(plan.command.clone()),
        args: plan.shell.args().iter().map(|a| a.to_string()).collect(),
        working_directory: shells::system_dir().ok(),
        ..Default::default()
    };
    match view::run(labels, command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            launch::tell(
                PRODUCT,
                &format!("{} did not start: {e}", plan.shell.name()),
            );
            ExitCode::from(3)
        }
    }
}
