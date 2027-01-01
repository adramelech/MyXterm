// Modified by the MyXterm project; see MYXTERM_PATCH.md. (This file is new.)
//! The files that the redirections of one command write to.
//!
//! Upstream empties such a file while it still reads the command line. A command that then refuses, as `cat a b > b` does,
//! refuses too late: the text of `b` is gone. Here the files are emptied right before the command starts, and the
//! program that embeds the shell is asked first ([`REFUSES`]).

use std::fs::File;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::commands::CommandArg;
use crate::openfiles::{OpenFile, OpenFiles};
use crate::{ExecutionParameters, Shell, extensions};

/// A command that is about to write into a file of its own redirection. Nothing has been changed in it yet.
#[derive(Debug)]
pub struct Redirected<'a> {
    /// The command's name as it was written; never that of a function.
    pub command: &'a str,
    /// Its arguments, without the name.
    pub args: &'a [String],
    /// The folder that relative names start from.
    pub folder: &'a Path,
    /// The file that the command reads as its standard input, if it is one.
    pub input: Option<&'a File>,
    /// The file that it writes to.
    pub output: &'a File,
}

/// Gives the message to print when a command must not run. Set by the program that embeds the shell.
pub static REFUSES: OnceLock<fn(&Redirected<'_>) -> Option<String>> = OnceLock::new();

/// The files of one command, in the order they were written in.
#[derive(Default)]
pub(crate) struct Outputs(Vec<(Arc<File>, bool)>);

impl Outputs {
    /// Notes an open file; `empties` for `>` and not for `>>`.
    pub(crate) fn add(&mut self, path: &Path, file: &OpenFile, empties: bool) {
        // `/dev/stdout` and the like are files that were open before.
        if crate::shell::fs::shell_fd_path_to_fd(path).is_none()
            && let OpenFile::File(file) = file
        {
            self.0.push((Arc::clone(file), empties));
        }
    }

    /// Why the command must not run, if [`REFUSES`] says so.
    pub(crate) fn refusal(
        &self,
        shell: &Shell<impl extensions::ShellExtensions>,
        params: &ExecutionParameters,
        args: &[CommandArg],
    ) -> Option<String> {
        let refuses = REFUSES.get()?;
        let (name, args) = args.split_first()?;
        let Some(OpenFile::File(output)) = params.try_fd(shell, OpenFiles::STDOUT_FD) else {
            return None;
        };
        if !self.0.iter().any(|(file, _)| Arc::ptr_eq(file, &output)) {
            return None;
        }
        let command = name.to_string();
        if shell.funcs().get(&command).is_some() {
            return None;
        }
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let input = match params.try_fd(shell, OpenFiles::STDIN_FD) {
            Some(OpenFile::File(file)) => Some(file),
            _ => None,
        };
        refuses(&Redirected {
            command: &command,
            args: &args,
            folder: shell.working_dir(),
            input: input.as_deref(),
            output: &output,
        })
    }

    /// Whether the command's messages go into one of the files too (`&> file`): then a refusal is shown, not written.
    pub(crate) fn take_errors(
        &self,
        shell: &Shell<impl extensions::ShellExtensions>,
        params: &ExecutionParameters,
    ) -> bool {
        match params.try_fd(shell, OpenFiles::STDERR_FD) {
            Some(OpenFile::File(errors)) => {
                let output = params.try_fd(shell, OpenFiles::STDOUT_FD);
                matches!(output, Some(OpenFile::File(output)) if Arc::ptr_eq(&errors, &output))
            }
            _ => false,
        }
    }

    /// Empties the files. Devices have nothing to empty.
    pub(crate) fn empty(self) -> std::io::Result<()> {
        for (file, empties) in self.0 {
            if empties && file.metadata().is_ok_and(|it| it.is_file() && it.len() > 0) {
                file.set_len(0)?;
            }
        }
        Ok(())
    }
}
