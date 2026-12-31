//! polkit: "may this program do `org.myxterm.unlock`?", which the installed action answers by asking for the password
//! of the person signed in (`auth_self`).

use crate::{ACTION, Answer, NoWay, Way};
use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::Value;

/// `AllowUserInteraction`.
const INTERACTIVE: u32 = 1;
/// Said beside a "yes" that is still valid from an earlier question (an administrator's rule can keep it for minutes).
const EARLIER: &str = "polkit.temporary_authorization_id";

type Details = HashMap<String, String>;
/// Authorized; somebody would have to be asked; the details.
type Said = (bool, bool, Details);

fn authority(bus: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        bus,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
}

/// What polkit says to one question without a window: whether there is one to ask at all.
#[derive(Debug, PartialEq, Eq)]
enum Quiet {
    /// It would ask.
    Asks,
    /// Yes, from an earlier question: to be given back before the next one.
    Earlier(String),
    /// Yes, and nobody was or will be asked.
    Always,
}

fn quiet((authorized, _, details): Said) -> Quiet {
    match (authorized, details.get(EARLIER)) {
        (false, _) => Quiet::Asks,
        (true, Some(id)) => Quiet::Earlier(id.clone()),
        (true, None) => Quiet::Always,
    }
}

/// polkit's own answer that something is wrong, or no polkit.
fn no_way(e: &zbus::Error) -> NoWay {
    match e {
        zbus::Error::MethodError(name, text, _)
            if name
                .as_str()
                .starts_with("org.freedesktop.PolicyKit1.Error") =>
        {
            refused(text.as_deref().unwrap_or_default())
        }
        _ => NoWay::NoPolkit,
    }
}

/// polkit's messages aren't translated.
fn refused(text: &str) -> NoWay {
    match text.contains("is not registered") {
        true => NoWay::NoAction,
        false => NoWay::Failed(text.chars().take(200).collect()),
    }
}

pub fn way() -> Result<Way, NoWay> {
    let bus = Connection::system().map_err(|_| NoWay::NoPolkit)?;
    match check(&bus, 0).map(quiet) {
        Ok(Quiet::Asks | Quiet::Earlier(_)) => Ok(Way::Polkit),
        Ok(Quiet::Always) => Err(NoWay::NoQuestion),
        Err(e) => Err(no_way(&e)),
    }
}

pub fn ask(_: Way, _: &str, _: Option<isize>) -> Answer {
    match asked() {
        Ok(answer) => answer,
        Err(e) => Answer::Failed(e.to_string()),
    }
}

/// A "yes" counts only if somebody was asked for it now.
fn asked() -> zbus::Result<Answer> {
    let bus = Connection::system()?;
    let mut before = quiet(check(&bus, 0)?);
    if let Quiet::Earlier(id) = &before {
        let _: () = authority(&bus)?.call("RevokeTemporaryAuthorizationById", &(id.as_str(),))?;
        before = quiet(check(&bus, 0)?);
    }
    if before != Quiet::Asks {
        return Ok(Answer::NoWay("polkit: it asks nobody".into()));
    }
    let (authorized, challenge, details) = check(&bus, INTERACTIVE)?;
    Ok(answer(authorized, challenge, &details))
}

fn check(bus: &Connection, flags: u32) -> zbus::Result<Said> {
    // Our own name on the bus: it can't be taken over by another process as a process number can.
    let me = bus.unique_name().map(|n| n.to_string()).unwrap_or_default();
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Value::from(me))]),
    );
    let details: HashMap<&str, &str> = HashMap::new();
    authority(bus)?.call("CheckAuthorization", &(subject, ACTION, details, flags, ""))
}

/// Only "authorized" opens the lock.
fn answer(authorized: bool, challenge: bool, details: &Details) -> Answer {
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

    /// Root, or a rule that says yes: a click would unlock.
    #[test]
    fn a_yes_without_a_question_is_no_way() {
        let earlier = HashMap::from([(EARLIER.to_string(), "tmpauthz7".to_string())]);
        assert_eq!(quiet((true, false, HashMap::new())), Quiet::Always);
        assert_eq!(quiet((false, true, HashMap::new())), Quiet::Asks);
        assert_eq!(quiet((false, false, HashMap::new())), Quiet::Asks);
        assert_eq!(
            quiet((true, false, earlier)),
            Quiet::Earlier("tmpauthz7".into())
        );
    }

    #[test]
    fn an_action_nobody_installed_is_said() {
        assert_eq!(
            refused("Action org.myxterm.unlock is not registered"),
            NoWay::NoAction
        );
        assert_eq!(refused("else"), NoWay::Failed("else".into()));
    }

    /// The answer on the wire is one structure, as polkit sends it.
    struct Authority;

    #[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
    impl Authority {
        fn check_authorization(
            &self,
            _subject: (String, HashMap<String, zbus::zvariant::OwnedValue>),
            action: String,
            _details: HashMap<String, String>,
            flags: u32,
            _cancel: String,
        ) -> zbus::fdo::Result<(Said,)> {
            assert_eq!(action, ACTION);
            match flags {
                0 => Ok(((false, true, HashMap::new()),)),
                _ => Ok(((true, false, HashMap::new()),)),
            }
        }
    }

    #[test]
    fn its_answer_is_read() {
        use zbus::blocking::connection::Builder;
        let (here, there) = std::os::unix::net::UnixStream::pair().expect("a pair");
        let server = std::thread::spawn(move || {
            Builder::async_io_unix_stream(there)
                .server(zbus::Guid::generate())
                .and_then(|b| {
                    b.p2p()
                        .serve_at("/org/freedesktop/PolicyKit1/Authority", Authority)
                })
                .and_then(|b| b.build())
        });
        let bus = Builder::async_io_unix_stream(here)
            .p2p()
            .build()
            .expect("a client");
        let _server = server.join().expect("a thread").expect("a server");
        let said = check(&bus, 0).expect("an answer");
        assert_eq!(quiet(said), Quiet::Asks);
        let (authorized, challenge, details) = check(&bus, INTERACTIVE).expect("an answer");
        assert_eq!(answer(authorized, challenge, &details), Answer::Yes);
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
