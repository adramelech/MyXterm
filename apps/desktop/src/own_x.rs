//! MyXterm's own X server (SSH-018, experimental, Windows; macOS with the feature `mac-x-server`): which connections use it, and what is said about it.
//!
//! Off unless the user switched it on for that saved session. Then the session uses this one and no other: a missing
//! program file is said in the tab, an X server found on this computer is not used instead.

use myxterm_l10n::tr;
use myxterm_sessions::{OwnXServer, SshOptions};
use myxterm_ssh::X11Mode;
use myxterm_sshterm::own_x::OwnX;
use myxterm_update::xserver::{Stop, Stopped, load};
use myxterm_x_launch::Cage;
use myxterm_x_server::SERVER_BUILD;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// Whether this build has a launcher for the server at all.
pub(crate) const HERE: bool = cfg!(any(
    windows,
    all(target_os = "macos", feature = "mac-x-server")
));

/// Whether the editor shows the option: on Windows, with the server program really beside this MyXterm. `on`: the
/// session has it on already (switched on elsewhere, or the program is gone since), so it can still be switched off.
pub fn offered(on: bool) -> bool {
    HERE && shown(on, &cage())
}

fn shown(on: bool, cage: &Cage) -> bool {
    on || cage.installed()
}

/// The plain warning, wherever the server is switched on or started.
pub fn warning() -> &'static str {
    if cfg!(target_os = "macos") {
        on_mac()
    } else {
        on_windows()
    }
}

/// The remote windows are windows of this computer there.
fn on_windows() -> &'static str {
    tr!(
        safety,
        "A program on the remote server can see this computer's screen. It can also open a window without a title that covers the whole screen and looks like the Windows sign-in, and it gets the password you type there. If the X server has a flaw, it could send keys to this computer. Use it only for servers you trust."
    )
}

/// They are drawn in a tab, by a server that reaches nothing else.
fn on_mac() -> &'static str {
    tr!(
        safety,
        "Remote programs are drawn in a tab of MyXterm. They can't see this Mac's screen or files, and your clipboard only when you paste in that tab. Every program of this connection can see what you type into any other of them, also a sudo password in a remote terminal. A program there can imitate any window. MyXterm never asks for a password inside that picture. Use it only for servers you trust."
    )
}

/// What Full mode costs and gives on a Mac, where the choice is made. `None` elsewhere: not measured there.
pub fn full_on_mac() -> Option<&'static str> {
    cfg!(target_os = "macos").then(|| {
        tr!(
            "Full mode lets a hostile program attack more of the X server. Some programs need it, and programs with GTK react faster in it: about 5 ms from a key to the picture instead of 50 ms in our test."
        )
    })
}

/// What a connection with these options uses: `None` = not our X server. `prod`: the session or its tab is PROD.
pub fn chosen(o: &SshOptions, prod: bool) -> Option<(X11Mode, OwnX)> {
    // Not `offered`: with the program missing the tab says so, and another X server is never used in its place.
    if !HERE {
        return None;
    }
    of(o, prod, cage)
}

fn of(o: &SshOptions, prod: bool, cage: impl FnOnce() -> Arc<Cage>) -> Option<(X11Mode, OwnX)> {
    let mode = match o.x11_own.filter(|_| o.x11)? {
        OwnXServer::Limited => X11Mode::Untrusted,
        OwnXServer::Full => X11Mode::Trusted,
    };
    let launcher = cage();
    Some((mode, OwnX { prod, launcher }))
}

/// The one launcher of this process. Making it removes what a killed MyXterm left behind, once and in the background.
fn cage() -> Arc<Cage> {
    static CAGE: OnceLock<Arc<Cage>> = OnceLock::new();
    CAGE.get_or_init(|| {
        // Without them the paths are not absolute, and the launcher answers that the program isn't there.
        let exe = std::env::current_exe().unwrap_or_default();
        let data = myxterm_paths::config_dir().unwrap_or_default();
        let cage = Cage::beside(&exe, &data, Box::new(may_start));
        let cage = cage.copies_in(myxterm_paths::cache_dir());
        #[cfg(all(target_os = "macos", feature = "mac-x-server"))]
        let cage = {
            let mut cage = cage;
            cage.show = Some(Box::new(crate::x_view::show));
            cage.max = myxterm_x_view::MAX;
            cage
        };
        let cage = Arc::new(cage);
        if cage.owners.is_absolute() {
            let owners = cage.owners.clone();
            let _ = std::thread::Builder::new()
                .name("x-sweep".into())
                .spawn(move || sweep(&owners));
        }
        cage
    })
    .clone()
}

/// For `myxterm --self-check --x-server`: the server beside this MyXterm starts in its cage, lets a program in and is
/// gone again. `None`: there is none beside it. On Windows it needs a visible desktop, as remote windows do. On a Mac the
/// picture goes where a tab would take it from, and nobody draws it.
pub fn self_check() -> Option<Result<(), String>> {
    #[cfg(all(target_os = "macos", feature = "mac-x-server"))]
    let _tabs = crate::x_view::opened();
    offered(false).then(|| myxterm_x_launch::starts(cage()))
}

fn sweep(owners: &Path) {
    myxterm_x_launch::sweep(owners);
}

/// The off-switch in the signed update data, as this computer saw it last. Read anew before every start: a check may have
/// come in since, in this MyXterm or in another one.
pub(crate) fn may_start(build: u32) -> Result<(), String> {
    let learnt = *LEARNT.lock().unwrap_or_else(|p| p.into_inner());
    learnt
        .may_start(build)
        .map_err(|_| stopped_line().to_string())?;
    match crate::updates::layout() {
        Some(l) => allowed(&l.x_server_stop(), build),
        None => Ok(()), // no profile, so no update check ever ran
    }
}

/// What the update checks of this process said, should the file on the disk be lost or not writable.
static LEARNT: Mutex<Stop> = Mutex::new(Stop::None);

/// An update check brought (or repeated) signed data. A stop ends the X servers that are running as well.
pub fn learnt(said: Stop) {
    let Stop::UpTo(n) = said else { return };
    let now = {
        let mut l = LEARNT.lock().unwrap_or_else(|p| p.into_inner());
        *l = l.after(Some(n));
        *l
    };
    if now.may_start(SERVER_BUILD).is_err() {
        myxterm_x_server::end_all(stopped_line());
    }
}

fn stopped_line() -> &'static str {
    tr!(
        safety,
        "MyXterm's X server is switched off by a signed security notice: this version of it has a flaw. Remote windows can't open until MyXterm is updated."
    )
}

fn allowed(record: &Path, build: u32) -> Result<(), String> {
    load(record).may_start(build).map_err(|why| {
        match why {
            Stopped::BySignedNotice => stopped_line(),
            Stopped::Unreadable => tr!(
                safety,
                "MyXterm's X server wasn't started: the file that says whether it is still safe can't be read. The next successful update check writes it anew."
            ),
        }
        .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> String {
        let page = include_str!("../../../docs/user/X11_FORWARDING.md");
        page.lines()
            .flat_map(|l| l.trim_start_matches('>').split_whitespace())
            .collect::<Vec<&str>>()
            .join(" ")
    }

    /// Gate R2, M4: what needs no flaw at all stands in the warning (a window without a title over the whole screen that
    /// looks like the Windows sign-in), and the user page says the same words.
    #[test]
    fn the_warning_names_the_faked_sign_in_and_the_user_page_agrees() {
        let w = on_windows();
        for said in [
            "see this computer's screen",
            "without a title that covers the whole screen",
            "looks like the Windows sign-in",
            "gets the password you type",
        ] {
            assert!(w.contains(said), "{said}");
        }
        assert!(page().contains(w), "docs/user/X11_FORWARDING.md");
    }

    /// The Mac's own warning: what the programs of one connection see of each other, and that a picture can lie. The user
    /// page has it too, with the limit that macOS doesn't let us close (Fable, addendum to round 2).
    #[test]
    fn the_mac_warning_names_what_remains_and_the_user_page_agrees() {
        let w = on_mac();
        for said in [
            "can see what you type into any other of them",
            "can imitate any window",
            "never asks for a password inside that picture",
        ] {
            assert!(w.contains(said), "{said}");
        }
        let page = page();
        assert!(page.contains(w), "docs/user/X11_FORWARDING.md");
        for said in [
            "finds a fault in the X server and takes it over",
            "may stop responding",
            "forced restart",
        ] {
            assert!(page.contains(said), "{said}");
        }
        assert_eq!(warning() == w, cfg!(target_os = "macos"));
    }

    /// The program is there and the signed entry names its build: it must not start.
    #[test]
    fn a_build_that_the_update_data_stopped_refuses_to_start() {
        use myxterm_x_launch::PROGRAM;
        use myxterm_x_server::Launcher;
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join(PROGRAM), b"").expect("program");
        let record = dir.path().join("x-server-stop");
        let r = record.clone();
        let cage = Cage::beside(
            &dir.path().join("myxterm.exe"),
            dir.path(),
            Box::new(move |build| allowed(&r, build)),
        );
        assert_eq!(cage.ready(), Ok(()));
        std::fs::write(&record, format!("{}\n", SERVER_BUILD - 1)).expect("record");
        assert_eq!(cage.ready(), Ok(()), "an earlier build");
        std::fs::write(&record, format!("{SERVER_BUILD}\n")).expect("record");
        assert!(
            cage.ready()
                .expect_err("stopped")
                .contains("signed security notice")
        );
        std::fs::write(&record, "?").expect("record");
        assert!(cage.ready().expect_err("damaged").contains("can't be read"));
    }

    #[test]
    fn only_a_session_with_x11_and_our_server_on_uses_it() {
        let cage = || {
            let exe = Path::new("/nowhere/myxterm");
            Arc::new(Cage::beside(
                exe,
                Path::new("/nowhere/data"),
                Box::new(may_start),
            ))
        };
        let mode = |o: &SshOptions| of(o, false, cage).map(|(m, _)| m);
        let mut o = SshOptions::default();
        assert_eq!(mode(&o), None, "off by default");
        o.x11 = true;
        o.x11_trusted = true;
        assert_eq!(mode(&o), None, "X11 alone is another X server, as before");
        o.x11_own = Some(OwnXServer::Limited);
        assert_eq!(mode(&o), Some(X11Mode::Untrusted), "Trusted is for others");
        o.x11_own = Some(OwnXServer::Full);
        assert_eq!(mode(&o), Some(X11Mode::Trusted));
        assert!(of(&o, true, cage).is_some_and(|(_, x)| x.prod));
        o.x11 = false;
        assert_eq!(mode(&o), None, "X11 off is off");
        // No server program is beside a test: on Windows the session still uses ours and no other.
        o.x11 = true;
        assert_eq!(chosen(&o, false).is_some(), HERE, "Windows only");
    }

    /// A download without the server program shows no option for it.
    #[test]
    fn the_option_is_offered_only_with_the_program_beside_the_app() {
        use myxterm_x_launch::PROGRAM;
        let dir = tempfile::tempdir().expect("dir");
        let exe = dir.path().join("myxterm.exe");
        let cage = Cage::beside(&exe, dir.path(), Box::new(may_start));
        assert!(!shown(false, &cage), "no program, no option");
        assert!(shown(true, &cage), "a session that has it on can lose it");
        std::fs::create_dir_all(dir.path().join(PROGRAM)).expect("folder");
        assert!(!shown(false, &cage), "a folder of that name is no program");
        std::fs::remove_dir(dir.path().join(PROGRAM)).expect("remove");
        std::fs::write(dir.path().join(PROGRAM), b"x").expect("program");
        assert!(shown(false, &cage));
        assert!(!offered(false), "no program is beside a test");
        assert_eq!(offered(true), HERE);
    }
}
