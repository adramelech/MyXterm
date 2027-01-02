//! Whether the person's session is locked or another one is at the screen, as logind tells it. Its changes come by
//! themselves over D-Bus; here they are only read.
//!
//! Which session: not the one that MyXterm was started in. From a tmux that was begun over SSH that is another one, which
//! is never locked. It is the one that has this X server: by the name of the display, which some sign-in pages leave out,
//! or by the virtual terminal that the server is on.

#[cfg(target_os = "linux")]
pub use bus::{Session, find};

/// What logind says about one session of this user on this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct One {
    id: String,
    /// `x11`, `wayland`, `tty`, …
    kind: String,
    display: String,
    /// 0: none.
    terminal: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum Which<'a> {
    This(&'a One),
    /// The X server belongs to a Wayland session.
    Wayland,
    Unknown,
}

/// `:0` of `unix:0.1`.
fn server(display: &str) -> &str {
    let name = display.strip_prefix("unix").unwrap_or(display);
    name.split('.').next().unwrap_or(name)
}

/// `own`: the session of this process. `terminal`: where the X server says that it is.
fn choose<'a>(
    all: &'a [One],
    own: Option<&str>,
    display: &str,
    terminal: Option<u32>,
) -> Which<'a> {
    let mut x = all.iter().filter(|s| s.kind != "wayland");
    let named = |s: &&One| s.kind == "x11" && !s.display.is_empty() && !display.is_empty();
    if let Some(s) = (x.clone()).find(|s| named(s) && server(&s.display) == server(display)) {
        return Which::This(s);
    }
    if let Some(s) = (x.clone()).find(|s| s.terminal != 0 && Some(s.terminal) == terminal) {
        return Which::This(s);
    }
    // Nothing says where the server is: then the own session, if it is one with an X server and no other name.
    let own = |s: &&One| Some(s.id.as_str()) == own && s.kind == "x11" && s.display.is_empty();
    if terminal.is_none()
        && let Some(s) = x.find(own)
    {
        return Which::This(s);
    }
    match all.iter().any(|s| s.kind == "wayland") {
        true => Which::Wayland,
        false => Which::Unknown,
    }
}

/// Who doesn't answer may be locked: no answer is never "not locked" (release review S3).
#[cfg(any(target_os = "linux", test))]
fn away(active: Option<bool>, locked: Option<bool>) -> Option<crate::Away> {
    match (active, locked) {
        (Some(false), _) => Some(crate::Away::OtherSession),
        (Some(true), Some(false)) => None,
        _ => Some(crate::Away::Locked),
    }
}

#[cfg(target_os = "linux")]
mod bus {
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::OwnedObjectPath;

    use super::{One, Which, away, choose};
    use crate::Away;

    const NAME: &str = "org.freedesktop.login1";
    const SESSION: &str = "org.freedesktop.login1.Session";
    /// The most sessions that are looked at.
    const MOST: usize = 64;

    pub struct Session(Proxy<'static>);

    /// The session of this X server, and whether it is one of Wayland. No session: there is no logind, or it knows none
    /// with this server. `terminal`: the virtual terminal that the server is on, if it says so.
    pub fn find(display: &str, terminal: Option<u32>) -> (Option<Session>, bool) {
        ask(display, terminal).unwrap_or((None, false))
    }

    fn ask(display: &str, terminal: Option<u32>) -> Option<(Option<Session>, bool)> {
        let bus = Connection::system().ok()?;
        let manager = "org.freedesktop.login1.Manager";
        let all = Proxy::new(&bus, NAME, "/org/freedesktop/login1", manager).ok()?;
        let me = rustix::process::getuid().as_raw();
        let list: Vec<(String, u32, String, String, OwnedObjectPath)> =
            all.call("ListSessions", &()).ok()?;
        let mut mine = Vec::new();
        for (id, user, _, _, path) in list.into_iter().take(MOST) {
            if user != me {
                continue;
            }
            // One that ends meanwhile says nothing.
            let Ok(s) = Proxy::new(&bus, NAME, path, SESSION) else {
                continue;
            };
            if s.get_property("Remote").unwrap_or(true) {
                continue;
            }
            let one = One {
                id,
                kind: s.get_property("Type").unwrap_or_default(),
                display: s.get_property("Display").unwrap_or_default(),
                terminal: s.get_property("VTNr").unwrap_or_default(),
            };
            mine.push((one, s));
        }
        // "auto" is a name for the caller's own session.
        let own: Option<String> =
            (Proxy::new(&bus, NAME, "/org/freedesktop/login1/session/auto", SESSION).ok())
                .and_then(|s| s.get_property("Id").ok());
        let (ones, mut proxies): (Vec<One>, Vec<_>) = mine.into_iter().unzip();
        let at = match choose(&ones, own.as_deref(), display, terminal) {
            Which::This(one) => ones.iter().position(|o| o == one)?,
            Which::Wayland => return Some((None, true)),
            Which::Unknown => return Some((None, false)),
        };
        let session = Session(proxies.swap_remove(at));
        // Asked once now: from here on the answers are kept up to date.
        session.says("Active").ok()?;
        session.says("LockedHint").ok()?;
        Some((Some(session), false))
    }

    impl Session {
        fn says(&self, what: &str) -> zbus::Result<bool> {
            self.0.get_property(what)
        }

        pub fn away(&self) -> Option<Away> {
            away(self.says("Active").ok(), self.says("LockedHint").ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(id: &str, kind: &str, display: &str, terminal: u32) -> One {
        One {
            id: id.into(),
            kind: kind.into(),
            display: display.into(),
            terminal,
        }
    }

    #[test]
    fn no_answer_counts_as_locked() {
        use crate::Away::{Locked, OtherSession};
        let (yes, no) = (Some(true), Some(false));
        for (active, locked, want) in [
            (yes, no, None),
            (yes, yes, Some(Locked)),
            (yes, None, Some(Locked)),
            (None, no, Some(Locked)),
            (None, None, Some(Locked)),
            (no, no, Some(OtherSession)),
            (no, None, Some(OtherSession)),
        ] {
            assert_eq!(away(active, locked), want, "{active:?} {locked:?}");
        }
    }

    #[test]
    fn the_session_of_the_server() {
        let desk = one("2", "x11", ":0", 2);
        let startx = one("5", "tty", "", 3);
        let other = one("7", "x11", ":1", 4);
        let all = [
            one("1", "tty", "", 1),
            desk.clone(),
            startx.clone(),
            other.clone(),
        ];
        // From a text console, from SSH (no session of its own here), and by all names of the display.
        for (own, display) in [(Some("1"), ":0"), (None, ":0.0"), (Some("7"), "unix:0")] {
            assert_eq!(choose(&all, own, display, None), Which::This(&desk));
        }
        assert_eq!(choose(&all, None, ":1", Some(4)), Which::This(&other));
        // `startx` tells logind no display.
        assert_eq!(choose(&all, None, ":3", Some(3)), Which::This(&startx));
        // The own one isn't taken when the server is known to be elsewhere, or when it is no session with a server.
        assert_eq!(choose(&all, Some("1"), ":9", Some(9)), Which::Unknown);
        assert_eq!(choose(&all, Some("1"), ":9", None), Which::Unknown);
        assert_eq!(choose(&all, Some("7"), ":9", None), Which::Unknown);
        let quiet = [one("3", "x11", "", 0)];
        assert_eq!(
            choose(&quiet, Some("3"), ":0", None),
            Which::This(&quiet[0])
        );
        assert_eq!(choose(&quiet, None, ":0", None), Which::Unknown);
        assert_eq!(choose(&[], None, ":0", Some(1)), Which::Unknown);
    }

    /// Review S7: an older XWayland doesn't say what it is.
    #[test]
    fn a_server_inside_of_wayland() {
        let all = [one("2", "wayland", "", 2), one("4", "tty", "", 3)];
        assert_eq!(choose(&all, None, ":0", None), Which::Wayland);
        assert_eq!(choose(&all, Some("2"), ":0", None), Which::Wayland);
        // Its number is the session's, but the server isn't.
        assert_eq!(choose(&all, None, ":0", Some(2)), Which::Wayland);
        assert_eq!(choose(&all, None, ":1", Some(3)), Which::This(&all[1]));
    }
}
