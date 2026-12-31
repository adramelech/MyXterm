//! A shell on this computer for a guest who signed in: by Telnet ([`Telnet`], SRV-105), and for the SSH server
//! ([`LocalShell`] is its [`Shells`]).
//!
//! This is the only one of the server crates that starts a program, and only the shell it was given. Whoever signs in can
//! do what the person at this computer can do. So:
//! - never with administrator rights: [`LocalShell::new`] refuses when MyXterm has them;
//! - no shell before the sign-in, a few at once ([`MAX_SHELLS`]), one for each address;
//! - its end is the end of everything in it: a session of its own (Unix) or a job (Windows), hung up and then killed;
//! - nothing from the guest gets into its environment but a terminal type from a short list.

#![deny(unsafe_code)]

#[cfg(unix)]
mod members;
#[cfg(unix)]
mod sessions;
mod telnet;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
mod wire;

#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

pub use telnet::{OTHER_PORT, PORT, Telnet};

use myxterm_net_servers::StartError;
use myxterm_net_servers::shell::{NoShell, Running, Shells, Size};
use std::collections::HashSet;
use std::ffi::OsString;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// At once, over all servers that share a [`LocalShell`].
pub const MAX_SHELLS: usize = 2;
/// From the hang-up to the kill.
const GRACE: Duration = Duration::from_secs(2);

/// The shell of a new local tab.
#[derive(Clone, Debug)]
pub struct Program {
    /// A full path.
    pub path: PathBuf,
    pub args: Vec<String>,
    /// Where it starts.
    pub home: PathBuf,
}

/// Starts shells for guests, as the person who runs MyXterm.
pub struct LocalShell {
    program: Program,
    open: Arc<Mutex<HashSet<IpAddr>>>,
}

/// MyXterm ends: so does every guest's shell with everything in it, and no new one starts. It hangs them up, waits for at
/// most `grace`, kills who is still there, and returns; `false` if somebody was there half a second later, still. At once
/// when there is no shell.
///
/// If MyXterm is killed instead, or crashes, nobody does this. The system hangs up the terminal then, which ends the shell
/// and what listens to it, but on Unix not a program that ignores that. (`PR_SET_PDEATHSIG` of Linux is no help: it reaches
/// the shell alone, and that hears the hang-up anyway.)
pub fn end_all(grace: Duration) -> bool {
    #[cfg(unix)]
    return sessions::end_all(grace);
    // Windows does it by itself, also when MyXterm is killed: the job's last handle is closed with the process.
    #[cfg(windows)]
    {
        let _ = grace;
        true
    }
}

/// Whether MyXterm runs as an administrator or as root.
fn elevated() -> bool {
    #[cfg(unix)]
    return rustix::process::geteuid().is_root() || rustix::process::getuid().is_root();
    #[cfg(windows)]
    return myxterm_elevation::app_elevated();
}

impl LocalShell {
    pub fn new(program: Program) -> Result<Arc<LocalShell>, StartError> {
        LocalShell::checked(program, elevated())
    }

    fn checked(program: Program, elevated: bool) -> Result<Arc<LocalShell>, StartError> {
        if elevated {
            return Err(StartError::Elevated);
        }
        // A name alone could mean another program in another folder.
        if !program.path.is_absolute() {
            let text = format!("{}: not a full path", program.path.display());
            return Err(StartError::Other(text));
        }
        Ok(Arc::new(LocalShell {
            program,
            open: Arc::default(),
        }))
    }
}

/// A shell's place; dropping it gives the place back.
struct Place {
    open: Arc<Mutex<HashSet<IpAddr>>>,
    whom: IpAddr,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
        open.remove(&self.whom);
    }
}

impl Shells for LocalShell {
    fn start(&self, whom: IpAddr, term: &str, size: Size) -> Result<Running, NoShell> {
        let place = {
            let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
            if open.len() >= MAX_SHELLS || !open.insert(whom) {
                return Err(NoShell::Taken);
            }
            Place {
                open: Arc::clone(&self.open),
                whom,
            }
        };
        let mut run = system::start(&self.program, term, size).map_err(NoShell::Failed)?;
        run.end = Box::new((run.end, place));
        Ok(run)
    }
}

/// MyXterm's environment for a guest's shell: without what is MyXterm's own.
fn environment(term: &str) -> Vec<(OsString, OsString)> {
    clean(std::env::vars_os(), term)
}

fn clean(all: impl Iterator<Item = (OsString, OsString)>, term: &str) -> Vec<(OsString, OsString)> {
    // The terminal that MyXterm was started from is not the guest's.
    const NOT: [&str; 9] = [
        "BW_SESSION",
        "COLORTERM",
        "TERM",
        "TERMINFO",
        "TERMCAP",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "TERM_SESSION_ID",
        "WINDOWID",
    ];
    all.filter(|(name, _)| {
        let name = name.to_string_lossy().to_ascii_uppercase();
        !name.starts_with("MYXTERM") && !NOT.contains(&name.as_str())
    })
    .chain([("TERM".into(), term.into())])
    .collect()
}

#[cfg(test)]
mod tests;
