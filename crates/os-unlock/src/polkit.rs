//! polkit: "may this program do `org.myxterm.unlock`?", which the installed action answers by asking for the password
//! of the person signed in (`auth_self`).

use crate::{ACTION, Answer, NoWay, Way};
use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::Value;

/// `AllowUserInteraction`.
const INTERACTIVE: u32 = 1;

/// One action as polkit lists it: id, description, message, vendor, its URL, icon, the three defaults, annotations.
type Listed = (
    String,
    String,
    String,
    String,
    String,
    String,
    u32,
    u32,
    u32,
    HashMap<String, String>,
);

fn authority(bus: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        bus,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
}

pub fn way() -> Result<Way, NoWay> {
    let bus = Connection::system().map_err(|_| NoWay::NoPolkit)?;
    let actions: Vec<Listed> = authority(&bus)
        .and_then(|p| p.call("EnumerateActions", &("",)))
        .map_err(|_| NoWay::NoPolkit)?;
    match actions.iter().any(|a| a.0 == ACTION) {
        true => Ok(Way::Polkit),
        false => Err(NoWay::NoAction),
    }
}

pub fn ask(_: Way, _: &str, _: Option<isize>) -> Answer {
    match check() {
        Ok((authorized, challenge, details)) => answer(authorized, challenge, &details),
        Err(e) => Answer::Failed(e.to_string()),
    }
}

fn check() -> zbus::Result<(bool, bool, HashMap<String, String>)> {
    let bus = Connection::system()?;
    // Our own name on the bus: it can't be taken over by another process as a process number can.
    let me = bus.unique_name().map(|n| n.to_string()).unwrap_or_default();
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Value::from(me))]),
    );
    let details: HashMap<&str, &str> = HashMap::new();
    authority(&bus)?.call(
        "CheckAuthorization",
        &(subject, ACTION, details, INTERACTIVE, ""),
    )
}

/// Only "authorized" opens the lock.
fn answer(authorized: bool, challenge: bool, details: &HashMap<String, String>) -> Answer {
    if authorized {
        Answer::Yes
    } else if details.contains_key("polkit.dismissed") {
        Answer::Cancelled
    } else if challenge {
        // Somebody would have to be asked, and no program of this desktop does that.
        Answer::NoWay("polkit: no authentication agent".into())
    } else {
        Answer::No
    }
}

pub fn idle() -> Option<std::time::Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_authorized_opens() {
        let none = HashMap::new();
        assert_eq!(answer(true, false, &none), Answer::Yes);
        assert_eq!(answer(false, false, &none), Answer::No);
        assert!(matches!(answer(false, true, &none), Answer::NoWay(_)));
        let closed = HashMap::from([("polkit.dismissed".to_string(), "true".to_string())]);
        assert_eq!(answer(false, false, &closed), Answer::Cancelled);
    }

    /// The installed action asks for the password of the person signed in, whoever and wherever that is.
    #[test]
    fn the_action_asks_for_the_own_password() {
        let policy = include_str!("../../../packaging/linux/org.myxterm.unlock.policy");
        assert!(policy.contains(&format!("<action id=\"{ACTION}\">")));
        assert_eq!(policy.matches(">auth_self<").count(), 3);
        assert!(!policy.contains(">yes<") && !policy.contains("_keep"));
    }
}
