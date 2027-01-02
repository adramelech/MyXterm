//! Whether the person's session is locked or another one is at the screen, as logind tells it. Its changes come by
//! themselves over D-Bus; here they are only read.

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

use crate::Away;

const NAME: &str = "org.freedesktop.login1";

pub struct Session(Proxy<'static>);

impl Session {
    /// `None` on a system without logind, or for a program that belongs to no session.
    pub fn open() -> Option<Session> {
        let bus = Connection::system().ok()?;
        let one = "org.freedesktop.login1.Session";
        // "auto" is a name for the caller's own session, but changes are told under its real one.
        let own = Proxy::new(&bus, NAME, "/org/freedesktop/login1/session/auto", one).ok()?;
        let id: String = own.get_property("Id").ok()?;
        let all = Proxy::new(
            &bus,
            NAME,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .ok()?;
        let path: OwnedObjectPath = all.call("GetSession", &(id,)).ok()?;
        let session = Session(Proxy::new(&bus, NAME, path, one).ok()?);
        // Asked once now: from here on the answers are kept up to date.
        session.says("Active")?;
        session.says("LockedHint")?;
        Some(session)
    }

    fn says(&self, what: &str) -> Option<bool> {
        self.0.get_property(what).ok()
    }

    pub fn away(&self) -> Option<Away> {
        if self.says("Active") == Some(false) {
            return Some(Away::OtherSession);
        }
        (self.says("LockedHint") == Some(true)).then_some(Away::Locked)
    }
}
