//! Starts MyXterm's X server on Windows in its cage and hands sockets into it: the platform layer below
//! `myxterm-x-server`. The unsafe Windows calls are in `win.rs`; what can be decided without them is here and in the
//! modules beside it, with tests on every system.
//!
//! **The cage** (prototype and review of 2026-12-25): an app container without any capability, made for this one server,
//! under a token in which the person's own account and the administrators count for refusals only, at low integrity; no
//! child processes, no executable memory, no libraries from the network or from low-integrity places, an almost empty
//! environment, a job that ends it with MyXterm. What Windows really gave the process is read back **before its first instruction**; if anything differs the
//! process ends and no server runs. There is no weaker cage to fall back to.
//!
//! It closes the person's files and registry, the network, the clipboard and other programs' processes. **It does not
//! close the screen**: a server with windows on the desktop can copy it. Nothing here may claim otherwise.

#![cfg_attr(not(windows), forbid(unsafe_code))]

pub mod keymap;
pub mod owner;
mod token;
#[cfg(windows)]
mod win;

use myxterm_x_server::{Launch, Launched, Launcher};
use std::path::{Path, PathBuf};

/// The folder beside MyXterm's program that holds the server, when it is there.
pub const FOLDER: &str = "xserver";
/// The server program in [`FOLDER`].
pub const PROGRAM: &str = "myxterm-xserver.exe";

/// The line for a missing program file.
pub const MISSING: &str = "MyXterm's X server isn't installed: its program file isn't beside MyXterm. Remote windows can't open; the terminal goes on.";
/// The line for a program file of another build.
#[cfg(windows)]
const OTHER_BUILD: &str =
    "The X server program beside MyXterm belongs to another version of MyXterm and wasn't used.";

/// Asked before every start with the build that would run ([`myxterm_x_server::SERVER_BUILD`]). `Err`: the line for the
/// tab; the server does not start.
pub type MayStart = Box<dyn Fn(u32) -> Result<(), String> + Send + Sync>;

/// Starts the server of one connection in the cage.
pub struct Cage {
    /// The folder with [`PROGRAM`] and `keymaps/`: beside the running MyXterm, never a setting.
    pub folder: PathBuf,
    /// Where the owner files of the container profiles are kept (`xserver` in MyXterm's data folder).
    pub owners: PathBuf,
    pub may_start: MayStart,
    /// Lab only: a window station and desktop that stand in for the visible one. Always `None` in the app.
    pub desktop: Option<String>,
    /// Lab only: gets the server's log, already harmless. The app keeps nothing of it.
    pub log: fn(&str),
}

impl Cage {
    /// The server beside the program `exe`, with owner files in `data`.
    pub fn beside(exe: &Path, data: &Path, may_start: MayStart) -> Cage {
        Cage {
            folder: exe.parent().unwrap_or(Path::new("")).join(FOLDER),
            owners: data.join(FOLDER),
            may_start,
            desktop: None,
            log: |_| {},
        }
    }

    /// Whether the program file is there. Nothing is started.
    pub fn installed(&self) -> bool {
        // A relative folder would be looked for in whatever folder MyXterm was started from.
        self.folder.is_absolute() && self.folder.join(PROGRAM).is_file()
    }
}

impl Launcher for Cage {
    fn ready(&self) -> Result<(), String> {
        if !self.installed() {
            return Err(MISSING.into());
        }
        (self.may_start)(myxterm_x_server::SERVER_BUILD)
    }

    fn launch(&self, l: &Launch) -> Result<Launched, String> {
        self.ready()?;
        #[cfg(windows)]
        return win::launch(self, l);
        #[cfg(not(windows))]
        {
            let _ = l;
            Err("MyXterm's X server is for Windows only.".into())
        }
    }
}

/// What [`sweep`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Swept {
    pub removed: usize,
    /// Another MyXterm of this person is using it.
    pub in_use: usize,
    /// Not provably ours: left alone.
    pub strange: usize,
}

/// Removes the container profiles that a killed MyXterm left behind. Only what is provably ours goes: our folder, our
/// kind of name, nobody holds the file, same account and computer, and the same mark on the profile itself.
pub fn sweep(owners: &Path) -> Swept {
    #[cfg(windows)]
    return win::sweep(owners);
    #[cfg(not(windows))]
    {
        let _ = owners;
        Swept::default()
    }
}

/// Lab only: a stand-in for the visible desktop, which an ssh session doesn't have, with the rights of the real one.
#[cfg(all(windows, feature = "lab"))]
pub mod lab {
    pub use crate::win::lab::{
        Shown, pipes_here, set_event, stand_in_desktop, wait_event, windows,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_x_server::{Mark, Mode, Sockets};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use zeroize::Zeroizing;

    fn launch() -> Launch {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = || TcpStream::connect(l.local_addr().unwrap()).unwrap();
        Launch {
            mode: Mode::Limited,
            cookie: Zeroizing::new([1; 16]),
            mark: Mark::new("web01", false),
            sockets: Sockets {
                control: s(),
                inner: [s(), s()],
                outer: [s(), s()],
            },
        }
    }

    #[test]
    fn a_missing_program_and_the_off_switch_are_plain_lines() {
        let d = tempfile::tempdir().unwrap();
        let asked = Arc::new(AtomicU32::new(0));
        let a = asked.clone();
        let cage = Cage::beside(
            &d.path().join("MyXterm.exe"),
            &d.path().join("data"),
            Box::new(move |build| {
                a.store(build, Ordering::SeqCst);
                Err("switched off".into())
            }),
        );
        assert_eq!(cage.launch(&launch()).err().as_deref(), Some(MISSING));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        std::fs::create_dir(d.path().join(FOLDER)).unwrap();
        std::fs::write(d.path().join(FOLDER).join(PROGRAM), b"not a program").unwrap();
        assert_eq!(
            cage.launch(&launch()).err().as_deref(),
            Some("switched off")
        );
        assert_eq!(asked.load(Ordering::SeqCst), myxterm_x_server::SERVER_BUILD);
        assert!(!d.path().join("data").exists(), "nothing was prepared");
    }
}
