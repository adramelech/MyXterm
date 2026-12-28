//! Starts MyXterm's X server on Windows in its cage and hands sockets into it: the platform layer below
//! `myxterm-x-server`. The unsafe Windows calls are in `win.rs`; what can be decided without them is here and in the
//! modules beside it, with tests on every system.
//!
//! **The cage** (prototype and review of 2026-12-25): an app container without any capability (in the Store version Windows
//! adds the package's own, which opens its program folder for reading), made for this one server, that belongs to no app
//! package (the Store version starts a checked copy from outside its package, `outside.rs`),
//! under a token in which the person's own account and the administrators count for refusals only, at low integrity; no
//! child processes, no executable memory, no libraries from the network or from low-integrity places, an almost empty
//! environment, a job that ends it with MyXterm. What Windows really gave the process is read back **before its first instruction**; if anything differs the
//! process ends and no server runs. There is no weaker cage to fall back to.
//!
//! It closes the person's files (on drives where Windows keeps permissions with each file) and registry, the network, the clipboard and other programs' processes. **It does not
//! close the screen**: a server with windows on the desktop can copy it. Nothing here may claim otherwise.

#![cfg_attr(not(any(windows, target_os = "macos")), forbid(unsafe_code))]
#![cfg_attr(target_os = "macos", deny(unsafe_code))]

pub mod keymap;
#[cfg(all(target_os = "macos", feature = "mac"))]
pub mod mac;
mod macho;
mod outside;
pub mod owner;
mod token;
#[cfg(windows)]
mod win;

use myxterm_x_server::{
    Cookie, Launch, Launched, Launcher, Mark, Mode, Own, Pane, READY_TIME, verify_mode,
};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The folder in MyXterm's data folder with the owner files.
const OWNERS: &str = "xserver";
/// The server program, beside MyXterm's own when it is there. A single file in that very folder, because that is what a
/// portable MyXterm of any version updates.
pub const PROGRAM: &str = if cfg!(target_os = "macos") {
    "myxterm-xserver"
} else {
    "myxterm-xserver.exe"
};

/// The line for a missing program file.
pub const MISSING: &str = "MyXterm's X server isn't installed: its program file isn't beside MyXterm. Remote windows can't open; the terminal goes on.";
/// The line for a program file of another build.
const OTHER_BUILD: &str = "The X server program beside MyXterm belongs to another version of MyXterm and wasn't used. Install MyXterm again to get the right one; the terminal goes on.";
/// The line for a program or data folder on FAT, exFAT and the like: the cage would keep the server from no file there.
#[cfg(windows)]
const NO_RIGHTS: &str = "MyXterm's X server doesn't start from this drive: it has no Windows file permissions (FAT or exFAT), so nothing would keep the server away from your files. Remote windows can't open; the terminal goes on.";

/// The SHA-256 of the server program that was packaged with this MyXterm, as the release build knows it. Empty in every other
/// build, which then starts no server program at all.
const SUM: &str = match option_env!("MYXTERM_X_SERVER_SHA256") {
    Some(s) => s,
    None => "",
};

/// Asked before every start with the build that would run ([`myxterm_x_server::SERVER_BUILD`]). `Err`: the line for the
/// tab; the server does not start.
pub type MayStart = Box<dyn Fn(u32) -> Result<(), String> + Send + Sync>;

/// Starts the server of one connection in the cage.
pub struct Cage {
    /// The folder with [`PROGRAM`]: that of the running MyXterm, never a setting.
    pub folder: PathBuf,
    /// Where the owner files of the container profiles are kept (`xserver` in MyXterm's data folder).
    pub owners: PathBuf,
    /// In the Store version: where the copy goes that is started in place of the package's own file.
    copies: Option<PathBuf>,
    /// The container of the last start.
    #[cfg_attr(not(windows), allow(dead_code))]
    last: Mutex<Option<owner::Owner>>,
    pub may_start: MayStart,
    /// The SHA-256 in small hex letters that [`PROGRAM`] must have.
    sum: &'static str,
    sum_of: SumOf,
    /// Takes any file as the program.
    #[cfg(any(test, feature = "lab"))]
    pub any_program: bool,
    /// Lab only: starts the server in place of `sandbox-exec`; gets its path, and hands on standard input and error.
    #[cfg(all(target_os = "macos", feature = "mac", any(test, feature = "lab")))]
    pub starter: Option<std::path::PathBuf>,
    /// Lab only: goes to the program in place of the keymap for the person's keyboard.
    pub keymap: Option<Vec<u8>>,
    /// Lab only: a window station and desktop that stand in for the visible one. Always `None` in the app.
    pub desktop: Option<String>,
    /// macOS: who draws the windows of a server that has no screen. `None`: no server starts.
    #[cfg(all(target_os = "macos", feature = "mac"))]
    pub show: Option<mac::Show>,
    /// macOS: the largest screen such a server can get.
    #[cfg(all(target_os = "macos", feature = "mac"))]
    pub max: mac::Size,
    /// Lab only: gets the server's log, already harmless. The app keeps nothing of it.
    pub log: fn(&str),
}

impl Cage {
    /// The server beside the program `exe`, with owner files in `data`.
    pub fn beside(exe: &Path, data: &Path, may_start: MayStart) -> Cage {
        Cage {
            folder: exe.parent().unwrap_or(Path::new("")).into(),
            owners: data.join(OWNERS),
            copies: myxterm_package_identity::is_packaged().then(|| data.join(outside::COPIES)),
            last: Mutex::new(None),
            may_start,
            sum: SUM,
            sum_of: SUM_OF,
            #[cfg(any(test, feature = "lab"))]
            any_program: false,
            #[cfg(all(target_os = "macos", feature = "mac", any(test, feature = "lab")))]
            starter: None,
            keymap: None,
            desktop: None,
            #[cfg(all(target_os = "macos", feature = "mac"))]
            show: None,
            #[cfg(all(target_os = "macos", feature = "mac"))]
            max: (1920, 1200),
            log: |_| {},
        }
    }

    /// Where the Store version keeps the copy it starts: a folder of this computer, not one that travels with the account.
    pub fn copies_in(mut self, cache: Option<PathBuf>) -> Cage {
        if let (Some(at), Some(cache)) = (&mut self.copies, cache) {
            *at = cache.join(outside::COPIES);
        }
        self
    }

    /// Whether the program file is there. Nothing is started.
    pub fn installed(&self) -> bool {
        // A relative folder would be looked for in whatever folder MyXterm was started from.
        self.folder.is_absolute() && self.folder.join(PROGRAM).is_file()
    }

    /// The program file in `folder`, when it is the one that was packaged with this MyXterm. Windows lets nobody change or
    /// replace it while it is open, so what was checked is what starts.
    fn checked(&self, folder: &Path) -> Result<File, String> {
        let unread = |e| format!("The X server program beside MyXterm can't be read: {e}");
        let mut open = OpenOptions::new();
        open.read(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut open, 1); // FILE_SHARE_READ
        let mut file = open.open(folder.join(PROGRAM)).map_err(unread)?;
        #[cfg(any(test, feature = "lab"))]
        if self.any_program {
            return Ok(file);
        }
        let is = (self.sum_of)(&mut file).map_err(unread)?;
        (is.as_deref() == Some(self.sum))
            .then_some(file)
            .ok_or(OTHER_BUILD.into())
    }
}

/// The way to a file's sum. `None`: it is no program file of ours at all.
type SumOf = fn(&mut File) -> std::io::Result<Option<String>>;

/// What [`SUM`] is the sum of: the whole file, on macOS without its signature.
const SUM_OF: SumOf = if cfg!(target_os = "macos") {
    unsigned
} else {
    whole
};

fn unsigned(file: &mut File) -> std::io::Result<Option<String>> {
    let mut all = Vec::new();
    file.take(macho::LARGEST).read_to_end(&mut all)?;
    Ok(macho::sum(all))
}

fn whole(file: &mut File) -> std::io::Result<Option<String>> {
    let mut sum = Sha256::new();
    let mut part = vec![0; 256 * 1024];
    loop {
        match file.read(&mut part)? {
            0 => break,
            n => sum.update(&part[..n]),
        }
    }
    let sum = sum.finalize();
    Ok(Some(sum.iter().map(|b| format!("{b:02x}")).collect()))
}

impl Launcher for Cage {
    fn ready(&self) -> Result<(), String> {
        if !self.installed() {
            return Err(MISSING.into());
        }
        #[cfg(all(target_os = "macos", feature = "mac"))]
        if mac::translated() {
            return Err(mac::TRANSLATED.into());
        }
        (self.may_start)(myxterm_x_server::SERVER_BUILD)
    }

    fn launch(&self, l: &Launch) -> Result<Launched, String> {
        self.ready()?;
        #[cfg(windows)]
        if [Some(&self.folder), Some(&self.owners), self.copies.as_ref()]
            .into_iter()
            .flatten()
            .any(|p| !win::has_rights(p))
        {
            return Err(NO_RIGHTS.into());
        }
        // Open until the server runs.
        #[cfg_attr(
            not(all(target_os = "macos", feature = "mac")),
            allow(unused_variables)
        )]
        let (program, folder) = match &self.copies {
            None => (vec![self.checked(&self.folder)?], self.folder.clone()),
            Some(copies) => self.outside(copies)?,
        };
        #[cfg(windows)]
        return win::launch(self, &folder, l);
        #[cfg(all(target_os = "macos", feature = "mac"))]
        {
            let checked = program.last().ok_or(MISSING)?;
            mac::launch(self, &folder, checked, l)
        }
        #[cfg(not(any(windows, all(target_os = "macos", feature = "mac"))))]
        {
            let _ = (l, folder);
            Err("This MyXterm has no X server of its own.".into())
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

/// What the last server of this cage left: its container or its owner file. `None`: nothing.
#[cfg(not(all(target_os = "macos", feature = "mac")))]
fn left(cage: &Cage) -> Result<Option<String>, String> {
    let last = cage.last.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(o) = last.as_ref() else {
        return Err("the X server ran, and nobody knows in which container".into());
    };
    let gone = !cage.owners.join(o.file_name()).exists();
    #[cfg(windows)]
    let gone = gone && matches!(win::profile_tag(o), Ok(None));
    Ok((!gone).then(|| format!("the X server's container {}", o.name)))
}

/// A server here has no container, no file and no name for its sockets: there is only the process.
#[cfg(all(target_os = "macos", feature = "mac"))]
fn left(_: &Cage) -> Result<Option<String>, String> {
    Ok(mac::one_runs().then(|| "the X server".into()))
}

/// Starts the server as a session does, lets one made-up remote program in, ends it and sees that the container of this very
/// server (on a Mac: the process) is gone. What a killed MyXterm left is removed first. Opens no window. Blocks. `Err`: the line that the tab would show.
pub fn starts(cage: Arc<Cage>) -> Result<(), String> {
    let text = |e: std::io::Error| e.to_string();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(text)?;
    let fresh = || {
        let mut c = Cookie::new([0; 16]);
        getrandom::fill(&mut c[..]).map_err(|e| e.to_string())?;
        Ok::<_, String>(c)
    };
    let (door, inner) = (fresh()?, fresh()?);
    sweep(&cage.owners);
    let started = cage.clone();
    let why = Arc::new(Mutex::new(None));
    let said = why.clone();
    let say = move |t| {
        said.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(t);
    };
    let pane = Pane {
        ask: None,
        say: Box::new(say),
    };
    let right = rt.block_on(async {
        let own = Own::new(
            Mode::Limited,
            Mark::new("self-check", false),
            inner,
            cage,
            pane,
        );
        let (mut program, near) = tokio::io::duplex(1 << 16);
        let right = tokio::select! {
            r = verify_mode(&mut program, &door, Mode::Limited, READY_TIME * 4) => r,
            _ = own.serve(near, &door, || {}) => false,
        };
        own.end();
        right
    });
    if !right {
        let said = why.lock().unwrap_or_else(PoisonError::into_inner).take();
        return Err(said.unwrap_or_else(|| "the X server let no program in".into()));
    }
    // The thread that waits for the end of the process removes the container.
    for _ in 0..100 {
        if left(&started)?.is_none() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let left = left(&started)?.unwrap_or_default();
    Err(format!("{left} is still there 10 seconds after its end"))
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
    #[cfg(not(windows))]
    use myxterm_x_server::Socket;
    use myxterm_x_server::{Mark, Mode, Sockets};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use zeroize::Zeroizing;

    fn launch() -> Launch {
        #[cfg(windows)]
        let s = || {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap()
        };
        #[cfg(not(windows))]
        let s = || Socket::pair().unwrap().0;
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
        std::fs::write(d.path().join(PROGRAM), b"not a program").unwrap();
        assert_eq!(
            cage.launch(&launch()).err().as_deref(),
            Some("switched off")
        );
        assert_eq!(asked.load(Ordering::SeqCst), myxterm_x_server::SERVER_BUILD);
        assert!(!d.path().join("data").exists(), "nothing was prepared");
    }

    /// The off-switch names builds by number, so a server from other sources or patches needs another one. When this fails:
    /// raise `SERVER_BUILD` and `HANDED_BUILD` for a server that went out, then put the new fingerprint here.
    #[test]
    fn a_changed_server_gets_a_new_number() {
        let windows = Path::new("../../packaging/windows/x-server");
        let mac = Path::new("../../packaging/macos/x-server");
        let patches = |of: &Path, some: &[&str]| {
            let all = std::fs::read_dir(of.join("patches")).unwrap();
            let mut all: Vec<_> = all.map(|f| f.unwrap().path()).collect();
            all.retain(|f| {
                let name = f.file_name().unwrap().to_str().unwrap();
                name.ends_with(".patch")
                    && (some.is_empty() || some.iter().any(|s| name.starts_with(s)))
            });
            all.sort();
            all
        };
        let print = |files: Vec<PathBuf>| {
            let mut sum = Sha256::new();
            for f in files {
                let mut text = std::fs::read(f).unwrap();
                text.retain(|b| *b != b'\r'); // a checkout on Windows
                sum.update(&text);
            }
            let sum = sum.finalize();
            sum[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let sources = vec![windows.join("sources.txt")];
        let on_windows = [sources.clone(), patches(windows, &[])].concat();
        // Those of Windows that packaging/macos/x-server/build.sh takes too.
        let shared = ["09-", "10-", "11-", "15-", "17-", "22-"];
        let build = std::fs::read_to_string(mac.join("build.sh")).unwrap();
        assert!(build.contains("/patches/{09,10,11,15,17,22}-*.patch"));
        let own = [mac.join("files.txt"), mac.join("ninja.py")];
        let on_mac = [
            sources,
            patches(windows, &shared),
            patches(mac, &[]),
            own.into(),
        ]
        .concat();
        assert_eq!(
            (
                myxterm_x_server::SERVER_BUILD,
                print(on_windows).as_str(),
                print(on_mac).as_str()
            ),
            (1, "f126b3c4ff81a656", "341e9099c2333721")
        );
    }

    /// Fable R2, M2: the server can't ask for every single path and address, so a wider profile must not come in unread.
    #[test]
    fn the_cage_allows_only_what_is_listed() {
        let rules = include_str!("mac.sb").lines();
        let rules: Vec<_> = rules
            .filter(|l| !l.is_empty() && !l.starts_with(';'))
            .collect();
        let reviewed = [
            r#"(version 1)"#,
            r#"(deny default)"#,
            r#"(allow process-exec (literal (param "SERVER")))"#,
            r#"(allow file-read* (literal (param "SERVER")) (subpath "/usr/lib") (subpath "/System/Library/dyld") (subpath "/System/Volumes/Preboot/Cryptexes/OS") (literal "/"))"#,
            r#"(allow file-map-executable (literal (param "SERVER")) (subpath "/usr/lib"))"#,
            r#"(deny process-info*)"#,
            r#"(allow process-info* (target self))"#,
            r#"(allow sysctl-read (sysctl-name "hw.pagesize_compat") (sysctl-name "hw.logicalcpu_max") (sysctl-name "kern.osproductversion") (sysctl-name "kern.argmax") (sysctl-name "vm.loadavg"))"#,
            r#"(when (defined? 'syscall-unix) (deny syscall-unix (syscall-number SYS_socket SYS_socketpair SYS_pipe SYS_kqueue)))"#,
            r#"(when (defined? 'dynamic-code-generation) (deny dynamic-code-generation))"#,
            r#"(when (defined? 'iokit-open-service) (deny iokit-open-service))"#,
            r#"(when (defined? 'nvram*) (deny nvram*))"#,
            r#"(when (defined? 'file-link) (deny file-link))"#,
        ];
        assert_eq!(rules, reviewed);
    }

    #[test]
    fn the_self_check_says_what_a_tab_would_say() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("MyXterm.exe");
        let cage = || Arc::new(Cage::beside(&exe, d.path(), Box::new(|_| Ok(()))));
        assert_eq!(starts(cage()).err().as_deref(), Some(MISSING));
        std::fs::write(d.path().join(PROGRAM), b"abc").unwrap();
        assert_eq!(starts(cage()).err().as_deref(), Some(OTHER_BUILD));
    }

    #[test]
    fn only_the_program_that_was_packaged_with_this_myxterm_starts() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("MyXterm.exe");
        let mut cage = Cage::beside(&exe, &d.path().join("data"), Box::new(|_| Ok(())));
        let program = d.path().join(PROGRAM);
        std::fs::write(&program, b"abc").unwrap();
        // A build that knows of no server takes none.
        assert_eq!(cage.launch(&launch()).err().as_deref(), Some(OTHER_BUILD));
        cage.sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        #[cfg(target_os = "macos")]
        assert!(cage.checked(d.path()).is_err(), "no program for macOS");
        cage.sum_of = whole;
        assert!(cage.checked(d.path()).is_ok());
        #[cfg(windows)]
        {
            let _held = cage.checked(d.path()).unwrap();
            assert!(std::fs::write(&program, b"abd").is_err());
            assert!(std::fs::remove_file(&program).is_err());
            let other = d.path().join("other");
            assert!(std::fs::rename(&program, &other).is_err());
            // What an update does.
            std::fs::write(&other, b"abd").unwrap();
            assert!(std::fs::rename(&other, &program).is_err());
        }
        std::fs::write(&program, b"abd").unwrap();
        assert_eq!(cage.launch(&launch()).err().as_deref(), Some(OTHER_BUILD));
        assert!(!d.path().join("data").exists(), "nothing was prepared");
    }
}
