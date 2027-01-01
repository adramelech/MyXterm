//! The shell: brush, with our commands known by name, bash's usual options, and Ctrl+C that works.

use std::ffi::OsString;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use brush_builtins::ShellBuilderExt as _;
use brush_core::builtins::{
    Builtin, ContentOptions, ContentType, Invocation, ParseArgs, Registration, UsageError,
};
use brush_core::commands::{CommandArg, ExecutionContext, ShellForCommand, SimpleCommand};
use brush_core::extensions::{ErrorFormatter, ShellExtensions, ShellExtensionsImpl};
use brush_core::{
    ExecutionExitCode, ExecutionResult, ProfileLoadBehavior, RcLoadBehavior, Shell, ShellVariable,
};
use brush_interactive::{
    InteractiveShell, MinimalInputBackend, ReedlineInputBackend, ShellError, UIOptions,
};

use crate::script::Starter;
use crate::{applets, console, files, guards, start};

const VERSION: &str = concat!(
    "MyXterm Unix shell ",
    env!("CARGO_PKG_VERSION"),
    " (brush 0.6.0)"
);
const USAGE: &str = "usage: sh [-eiluvxnfC] [-o option] [--norc] [--rcfile file] [-c command | -s | script] [argument ...]";

/// Names the history file; MyXterm sets it, so that a portable copy keeps the file with its other data.
const HISTORY_VARIABLE: &str = "MYXTERM_UNIX_HISTORY";

#[derive(Clone, Default)]
struct Messages;

impl ErrorFormatter for Messages {
    fn format_error(
        &self,
        error: &brush_core::Error,
        _shell: &Shell<impl ShellExtensions>,
    ) -> String {
        format!("sh: {error:#}\n")
    }
}

type Extensions = ShellExtensionsImpl<Messages, Starter>;

/// What the command line asks for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Request {
    command: Option<String>,
    interactive: bool,
    login: bool,
    from_stdin: bool,
    no_rc: bool,
    rc_file: Option<PathBuf>,
    /// `set` options by their long names, on and off.
    on: Vec<String>,
    off: Vec<String>,
    /// The script or, with `-c` and `-s`, the arguments.
    operands: Vec<String>,
}

/// Reads bash's options. `Err` is the message to print and the status to leave with.
fn parse(args: impl IntoIterator<Item = String>) -> Result<Request, (String, i32)> {
    let mut request = Request::default();
    let mut args = args.into_iter();
    let mut command_mode = false;
    while let Some(arg) = args.next() {
        let value = |args: &mut dyn Iterator<Item = String>| {
            args.next().ok_or_else(|| {
                (
                    format!("sh: {arg}: option requires an argument\n{USAGE}"),
                    2,
                )
            })
        };
        match arg.as_str() {
            "--" | "-" => break,
            "--help" => return Err((USAGE.to_owned(), 0)),
            "--version" => return Err((VERSION.to_owned(), 0)),
            "--login" => request.login = true,
            "--norc" => request.no_rc = true,
            "--noprofile" | "--noediting" | "--posix" => {}
            "--rcfile" | "--init-file" => request.rc_file = Some(value(&mut args)?.into()),
            _ if arg.starts_with("--") => {
                return Err((format!("sh: {arg}: invalid option\n{USAGE}"), 2));
            }
            _ if arg.len() > 1 && arg.starts_with(['-', '+']) => {
                let on = arg.starts_with('-');
                for letter in arg.chars().skip(1) {
                    let option = match letter {
                        'c' if on => {
                            command_mode = true;
                            continue;
                        }
                        's' if on => {
                            request.from_stdin = true;
                            continue;
                        }
                        'i' if on => {
                            request.interactive = true;
                            continue;
                        }
                        'l' if on => {
                            request.login = true;
                            continue;
                        }
                        'o' => value(&mut args)?,
                        'a' => "allexport".into(),
                        'e' => "errexit".into(),
                        'f' => "noglob".into(),
                        'n' => "noexec".into(),
                        'u' => "nounset".into(),
                        'v' => "verbose".into(),
                        'x' => "xtrace".into(),
                        'C' => "noclobber".into(),
                        _ => return Err((format!("sh: -{letter}: invalid option\n{USAGE}"), 2)),
                    };
                    if on {
                        &mut request.on
                    } else {
                        &mut request.off
                    }
                    .push(option);
                }
            }
            _ => {
                request.operands.push(arg);
                break;
            }
        }
    }
    request.operands.extend(args);
    if command_mode {
        if request.operands.is_empty() {
            return Err((format!("sh: -c: option requires an argument\n{USAGE}"), 2));
        }
        request.command = Some(request.operands.remove(0));
    }
    Ok(request)
}

/// Runs the shell and gives its exit status.
pub fn run(name: OsString, args: Vec<OsString>) -> i32 {
    let args = args
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned());
    let request = match parse(args) {
        Ok(request) => request,
        Err((message, 0)) => {
            println!("{message}");
            return 0;
        }
        Err((message, status)) => {
            eprintln!("{message}");
            return status;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("sh: cannot start: {err}");
            return 1;
        }
    };
    let _ = brush_core::outputs::REFUSES.set(guards::cat_reads_its_output);
    let _ = brush_core::history::CREATE.set(files::only_for_the_owner);
    console::keep_shell_alive_on_ctrl_c();
    let status = runtime.block_on(run_request(&name.to_string_lossy(), request));
    // A background command may still be waiting for something; the shell doesn't wait for it.
    runtime.shutdown_background();
    status
}

async fn run_request(name: &str, request: Request) -> i32 {
    let shell = match start_shell(name, &request).await {
        Ok(shell) => shell,
        Err(err) => {
            eprintln!("sh: cannot start: {err}");
            return 1;
        }
    };
    let shell = Arc::new(tokio::sync::Mutex::new(shell));
    let done = drive(&shell, &request).await;
    let shell = shell.lock().await;
    if !shell.jobs().jobs.is_empty() {
        // `server &` on the last line: this process mustn't be gone before the program has started
        // (on another thread).
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    match done {
        Ok(()) => shell.last_exit_status().into(),
        Err(ShellError::ShellError(err)) => {
            let _ = shell.display_error(&mut shell.stderr(), &err);
            1
        }
        Err(err) => {
            eprintln!("sh: {err}");
            1
        }
    }
}

async fn start_shell(name: &str, request: &Request) -> Result<Shell<Extensions>, ShellError> {
    let reads_commands =
        request.command.is_none() && (request.from_stdin || request.operands.is_empty());
    let interactive = request.interactive
        || (reads_commands && std::io::stdin().is_terminal() && std::io::stderr().is_terminal());
    // With -c the first operand is $0; a script sets it itself.
    let (shell_name, shell_args) = match (&request.command, request.from_stdin) {
        (Some(_), _) => (
            request
                .operands
                .first()
                .cloned()
                .unwrap_or_else(|| name.to_owned()),
            Some(request.operands.iter().skip(1).cloned().collect()),
        ),
        (None, true) => (name.to_owned(), Some(request.operands.clone())),
        (None, false) => (name.to_owned(), None),
    };
    let mut shell = Shell::builder_with_extensions::<Extensions>()
        .enable_options(request.on.clone())
        .disable_options(request.off.clone())
        .login(request.login)
        .interactive(interactive)
        .command_string_mode(request.command.is_some())
        .read_commands_from_stdin(reads_commands)
        .profile(ProfileLoadBehavior::Skip)
        .rc(RcLoadBehavior::Skip)
        .shell_name(shell_name)
        .maybe_shell_args(shell_args)
        .shell_product_display_str(VERSION.to_owned())
        .default_builtins(brush_builtins::BuiltinSet::BashMode)
        .build()
        .await?;

    for name in applets::names().chain(["sh", "bash"]) {
        shell
            .builtins_mut()
            .register_if_absent(name.to_owned(), Registration::of::<OwnCommand>());
    }
    set_variables(&mut shell, interactive)?;
    if let (true, Some(dropped)) = (
        interactive,
        start::DROPPED.get().filter(|it| !it.is_empty()),
    ) {
        let shown: Vec<String> = dropped
            .iter()
            .map(|entry| format!("'{}'", entry.display()))
            .collect();
        eprintln!(
            "sh: left out of PATH, because a program there could be from any folder: {}",
            shown.join(", ")
        );
    }

    // The user's own start file, only where someone types. `~/.bashrc` often belongs to Git Bash and is left alone.
    if interactive && !request.no_rc {
        let rc_file = request
            .rc_file
            .clone()
            .or_else(|| Some(home()?.join(".myxterm_unixrc")));
        let rc = rc_file.map_or(RcLoadBehavior::Skip, RcLoadBehavior::LoadCustom);
        shell.load_config(&ProfileLoadBehavior::Skip, &rc).await?;
    } else {
        shell
            .load_config(&ProfileLoadBehavior::Skip, &RcLoadBehavior::Skip)
            .await?;
    }
    Ok(shell)
}

/// The user's folder: `HOME` where it is set, otherwise what Windows says.
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
}

fn set_variables(shell: &mut Shell<Extensions>, interactive: bool) -> Result<(), ShellError> {
    let mut exported = |name: &str, value: &str| -> Result<(), ShellError> {
        let mut variable = ShellVariable::new(value);
        variable.export();
        Ok(shell.set_env_global(name, variable)?)
    };
    // uutils' sed and grep work byte by byte without a UTF-8 locale.
    if ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .all(|name| std::env::var_os(name).is_none_or(|value| value.is_empty()))
    {
        exported("LANG", "C.UTF-8")?;
    }
    // `/` in the names that `grep -r` prints, so that they survive a pipe into xargs.
    exported("UUTILS_PATH_SEPARATOR", "slash")?;
    if interactive {
        let history = std::env::var(HISTORY_VARIABLE)
            .ok()
            .filter(|path| !path.is_empty())
            .or_else(|| {
                Some(
                    home()?
                        .join(".myxterm_unix_history")
                        .to_string_lossy()
                        .into_owned(),
                )
            });
        if let Some(path) = history {
            // Also an old one, which may have the rights of a folder that everybody can read.
            if let Err(err) = files::only_for_the_owner(Path::new(&path)) {
                eprintln!("sh: the history file {path} can't be kept for you alone: {err}");
            }
            shell.set_env_global("HISTFILE", ShellVariable::new(path))?;
        }
        // A line that begins with a space isn't kept: the way to type a password into a command.
        shell.set_env_global("HISTCONTROL", ShellVariable::new("ignoreboth"))?;
        if std::env::var_os("PS1").is_none() {
            shell.set_env_global("PS1", ShellVariable::new(r"\[\e[32m\]\w\[\e[0m\] \$ "))?;
        }
    }
    Ok(())
}

async fn drive(
    shell: &brush_interactive::ShellRef<Extensions>,
    request: &Request,
) -> Result<(), ShellError> {
    if let Some(command) = &request.command {
        let _ = shell
            .lock()
            .await
            .run_dash_c_command(command.as_str())
            .await?;
        return Ok(());
    }
    if let (false, Some((script, args))) = (request.from_stdin, request.operands.split_first()) {
        let _ = shell
            .lock()
            .await
            .run_script(Path::new(script), args.iter())
            .await?;
        return Ok(());
    }
    let options = UIOptions::builder().disable_highlighting(true).build();
    if std::io::stdin().is_terminal() {
        let _utf8 = console::Utf8Output::new();
        let mut input = crate::input::Prompt::new(ReedlineInputBackend::new(&options, shell)?);
        InteractiveShell::new(shell, &mut input, &(&options).into())?
            .run_interactively()
            .await
    } else {
        InteractiveShell::new(shell, &mut MinimalInputBackend, &(&options).into())?
            .run_interactively()
            .await
    }
}

/// One of our commands inside the shell: starts this program again with the command's name.
// After `BundledCommand` in brush-shell 0.5.0 (MIT, Copyright (c) 2024 reuben olinsky).
struct OwnCommand {
    args: Vec<CommandArg>,
}

impl ParseArgs for OwnCommand {
    fn content(
        name: &str,
        kind: ContentType,
        _: &ContentOptions,
    ) -> Result<String, brush_core::Error> {
        Ok(match kind {
            ContentType::ShortDescription => format!("{name} - one of MyXterm's Unix commands"),
            ContentType::DetailedHelp => {
                format!("{name} - one of MyXterm's Unix commands. Try: {name} --help\n")
            }
            ContentType::ShortUsage | ContentType::ManPage => String::new(),
        })
    }

    fn parse(invocation: Invocation<'_>) -> Result<Self, UsageError> {
        Ok(Self {
            args: invocation.into_args(),
        })
    }
}

impl<SE: ShellExtensions> Builtin<SE> for OwnCommand {
    type Error = brush_core::Error;

    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        let Some(program) = start::this_program() else {
            eprintln!("sh: {}: cannot find this program", context.command_name);
            return Ok(ExecutionExitCode::CannotExecute.into());
        };
        let name = context.command_name.clone();
        // The first argument is argv[0], which the shell sets itself.
        let mut args = vec![
            CommandArg::String(String::new()),
            CommandArg::String(name.clone()),
        ];
        args.extend(self.args);
        let params = context.params.clone();
        let mut command = SimpleCommand::new(
            ShellForCommand::ParentShell(context.shell),
            context.params,
            program.to_string_lossy().into_owned(),
            args,
        );
        command.use_functions = false;
        let started = command.execute().await?;
        Ok(started.wait_in_foreground(&params).await?.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(args: &[&str]) -> Request {
        parse(args.iter().map(|&arg| arg.to_owned())).expect("a good command line")
    }

    #[test]
    fn options_as_bash_reads_them() {
        let got = request(&["-euo", "pipefail", "-c", "echo $1", "name", "one", "-x"]);
        assert_eq!(got.command.as_deref(), Some("echo $1"));
        assert_eq!(got.on, ["errexit", "nounset", "pipefail"]);
        assert_eq!(got.operands, ["name", "one", "-x"]);

        let got = request(&["+e", "script.sh", "-c", "--"]);
        assert_eq!(got.off, ["errexit"]);
        assert_eq!(got.operands, ["script.sh", "-c", "--"]);

        assert_eq!(request(&["--", "-x"]).operands, ["-x"]);
        assert_eq!(request(&["-lc", "ls"]).command.as_deref(), Some("ls"));
        assert!(request(&["-s", "a"]).from_stdin);
        for bad in [&["-c"][..], &["-Z"], &["--nonsense"], &["-o"]] {
            let got = parse(bad.iter().map(|&arg| arg.to_owned()));
            assert_eq!(got.expect_err("refused").1, 2, "{bad:?}");
        }
    }
}
