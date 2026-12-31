//! Where a saved session leads: the machine and the way to it. A saved login belongs to both. The same private address
//! behind another gateway or proxy is another machine (GHSA-46cm-f6wh-mw2h).

use myxterm_sessions::{Engine, Entry, Kind, Origin, ProxyKind, SessionsNow, SshOptions};
use myxterm_sshterm::broker::Still;
use std::sync::RwLock;

/// The saved sessions of this run.
static NOW: RwLock<Option<SessionsNow>> = RwLock::new(None);

/// The sessions file was read: from now on [`still`] looks there.
pub(crate) fn follow(sessions: SessionsNow) {
    *NOW.write().unwrap_or_else(|p| p.into_inner()) = Some(sessions);
}

/// Whether session `e`, whose login `credential` is about to be used, still leads to the same place and still names that
/// login when it is asked. For a host that isn't saved here (`~/.ssh/config`) there is nothing that could change.
pub(crate) fn still(e: &Entry, credential: &str) -> Still {
    still_named(e, credential, |e| e.credential.as_deref())
}

/// [`still`] for the login of the session's proxy.
pub(crate) fn still_proxy(e: &Entry, credential: &str) -> Still {
    still_named(e, credential, |e| {
        e.ssh.proxy.as_ref().and_then(|p| p.credential.as_deref())
    })
}

/// [`still`] for the login of the session's Remote Desktop Gateway.
pub(crate) fn still_gateway(e: &Entry, credential: &str) -> Still {
    still_named(e, credential, |e| {
        (e.desktop.gateway.as_ref()).and_then(|g| g.credential.as_deref())
    })
}

/// [`still`] for the password a session may send to `su` or `sudo` (AUTO-107): only while it is the chosen one of the saved
/// session and hasn't been sent with an unknown result. `None`: the session isn't saved, or leads elsewhere by now.
pub(crate) fn still_root(
    id: &str,
    t: &crate::connect::SshTarget,
    credential: &str,
) -> Option<Still> {
    let now = NOW.read().unwrap_or_else(|p| p.into_inner()).clone()?;
    let e = now.get(id)?;
    if !crate::workspace::still_leads_to(&e, t) {
        return None;
    }
    let still = still_named(&e, credential, |e| {
        (e.ssh.root_password.as_ref())
            .filter(|r| !r.unsure)
            .map(|r| r.credential.as_str())
    });
    still.holds().then_some(still)
}

fn still_named(
    e: &Entry,
    credential: &str,
    login: impl Fn(&Entry) -> Option<&str> + Send + Sync + 'static,
) -> Still {
    if e.id.is_empty() || e.origin != Origin::Saved {
        return Still::default();
    }
    let (id, place, credential) = (e.id.clone(), of(e), credential.to_string());
    Still::new(move || {
        let now = NOW.read().unwrap_or_else(|p| p.into_inner()).clone();
        // No sessions file was read in this run: only in tests that have no window.
        now.is_none_or(|now| {
            now.get(&id)
                .is_some_and(|e| of(&e) == place && login(&e) == Some(&credential))
        })
    })
}

/// [`still`] for a files-only session (FTP, S3) that signs in as `target` says.
pub(crate) fn still_target(target: &myxterm_file_login::Target) -> Still {
    let Some(id) = target.session.clone() else {
        return Still::default();
    };
    let target = target.clone();
    Still::new(move || {
        let now = NOW.read().unwrap_or_else(|p| p.into_inner()).clone();
        now.is_none_or(|now| {
            now.get(&id)
                .is_some_and(|e| myxterm_file_login::Target::of(&e).is_ok_and(|t| t == target))
        })
    })
}

/// How the first hop is reached. The proxy's own user name and credential are no part of the way.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Via<'a> {
    Direct,
    Command(&'a [String]),
    Server {
        socks: bool,
        host: String,
        port: u16,
    },
}

impl<'a> Via<'a> {
    /// As the engines read the options: the command first.
    pub(crate) fn of(o: &'a SshOptions) -> Via<'a> {
        if !o.proxy_command.is_empty() {
            return Via::Command(&o.proxy_command);
        }
        o.proxy.as_ref().map_or(Via::Direct, |p| Via::Server {
            socks: p.kind == ProxyKind::Socks5,
            host: p.host.to_ascii_lowercase(),
            port: p.port,
        })
    }

    pub(crate) fn of_engine(p: Option<&'a myxterm_ssh::Proxy>) -> Via<'a> {
        match p {
            None => Via::Direct,
            Some(myxterm_ssh::Proxy::Command(c)) => Via::Command(c),
            Some(myxterm_ssh::Proxy::Server(s)) => Via::Server {
                socks: s.kind == myxterm_ssh::ProxyKind::Socks5,
                host: s.host.to_ascii_lowercase(),
                port: s.port,
            },
        }
    }
}

/// The place in one comparable text. No secret and no credential is in it. A desktop that goes through another saved
/// session names that session, not where that one leads.
pub(crate) fn of(e: &Entry) -> String {
    let port = e.port.or(match e.kind {
        // The system's ssh takes the port from ~/.ssh/config then.
        Kind::Ssh if e.ssh.engine() == Engine::System => None,
        Kind::Mosh => None,
        Kind::Ssh => Some(22),
        Kind::Rdp => Some(myxterm_sessions::RDP_PORT),
        Kind::Telnet => Some(myxterm_sessions::TELNET_PORT),
        Kind::Vnc | Kind::Local | Kind::Serial | Kind::Web | Kind::Ftp | Kind::S3 => None,
    });
    format!(
        "{:?}",
        (
            e.kind,
            e.host.trim().to_ascii_lowercase(),
            port,
            e.user.as_deref().map(str::trim),
            e.jump.as_deref().map(str::trim).filter(|j| !j.is_empty()),
            Via::of(&e.ssh),
            &e.desktop.tunnel_via,
            // Whether the gateway gets the computer's password too is part of the way.
            (e.desktop.gateway.as_ref()).map(|g| (
                g.host.trim().to_ascii_lowercase(),
                g.port(),
                g.same_user
            )),
            e.serial.port.trim(),
            // How it connects, not which folder it shows first.
            (e.kind == Kind::Ftp).then_some((e.ftp.mode, e.ftp.anonymous)),
            (e.kind == Kind::S3).then(|| {
                let s = &e.s3;
                (s.service, &s.region, s.security, s.addressing, &s.bucket)
            }),
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The last look before a saved login is used (the only test here that follows a store).
    #[test]
    fn a_login_is_the_sessions_only_while_it_leads_there() {
        let dir = tempfile::tempdir().expect("dir");
        let mut store =
            myxterm_sessions::Store::load(dir.path().join("sessions.toml")).expect("store");
        let mut e = Entry {
            name: "db".into(),
            host: "10.0.0.5".into(),
            user: Some("ops".into()),
            credential: Some("c-1".into()),
            ..Entry::default()
        };
        e.id = store.add(e.clone()).expect("add");
        e = store.get(&e.id).expect("session").clone();
        follow(store.now());
        let (still, other) = (still(&e, "c-1"), super::still(&e, "c-2"));
        assert!(still.holds() && !other.holds());
        type Edit = fn(&mut Entry);
        let edits: [(bool, Edit); 4] = [
            (true, |e| e.name = "renamed".into()),
            (false, |e| e.host = "10.0.0.6".into()),
            (false, |e| e.jump = Some("ops@gw.lab".into())),
            (false, |e| e.credential = Some("c-2".into())),
        ];
        for (n, (holds, edit)) in edits.iter().enumerate() {
            let mut now = e.clone();
            edit(&mut now);
            store.update(now).expect("update");
            assert_eq!(still.holds(), *holds, "edit {n}");
            store.update(e.clone()).expect("back");
            assert!(still.holds(), "back {n}");
        }
        // Files-only sessions, whose sign-in has a target of its own.
        for kind in [Kind::Ftp, Kind::S3] {
            let mut f = Entry {
                name: "files".into(),
                kind,
                host: "files.lab".into(),
                credential: Some("c-1".into()),
                ..Entry::default()
            };
            f.s3.region = "us-east-1".into();
            f.s3.service = myxterm_sessions::s3::S3Service::Custom;
            f.id = store.add(f.clone()).expect("add");
            let f = store.get(&f.id).expect("session").clone();
            let target = myxterm_file_login::Target::of(&f).expect("a target");
            let still = still_target(&target);
            let edits: [(bool, Edit); 4] = [
                (true, |e| e.name = "renamed".into()),
                (false, |e| e.host = "other.lab".into()),
                (false, |e| e.port = Some(2121)),
                (false, |e| e.credential = Some("c-2".into())),
            ];
            for (n, (holds, edit)) in edits.iter().enumerate() {
                let mut now = f.clone();
                edit(&mut now);
                assert_eq!(of(&now) == of(&f), *holds || n == 3, "place {n}");
                store.update(now).expect("update");
                assert_eq!(still.holds(), *holds, "{kind:?} edit {n}");
                store.update(f.clone()).expect("back");
            }
            assert!(still.holds());
        }
        store.remove(&e.id).expect("remove");
        assert!(!still.holds(), "deleted");
        let host = Entry {
            origin: Origin::SshConfig,
            ..e
        };
        assert!(
            super::still(&host, "c-1").holds(),
            "nothing here can edit it"
        );
    }

    #[test]
    fn a_place_is_the_machine_and_the_way_and_nothing_else() {
        let e = Entry {
            name: "db".into(),
            host: "10.0.0.5".into(),
            user: Some("ops".into()),
            ..Entry::default()
        };
        let place = of(&e);
        // Only the system's ssh reads another port from ~/.ssh/config. The App Store edition never asks it.
        let store = crate::edition::STORE;
        for (engine, same) in [(Engine::Builtin, true), (Engine::System, store)] {
            let mut e = e.clone();
            e.ssh.engine = Some(engine);
            let without = of(&e);
            e.port = Some(22);
            assert_eq!(of(&e) == without, same, "{engine:?}");
        }
        type Edit = fn(&mut Entry);
        let same: [Edit; 4] = [
            |e| e.name = "renamed".into(),
            |e| e.credential = Some("c-1".into()),
            |e| e.environment = Some("PROD".into()),
            |e| e.jump = Some(" ".into()),
        ];
        for (n, edit) in same.iter().enumerate() {
            let mut e = e.clone();
            edit(&mut e);
            assert_eq!(of(&e), place, "same {n}");
        }
        let proxy = |host: &str, credential: Option<&str>| myxterm_sessions::Proxy {
            kind: ProxyKind::Socks5,
            host: host.into(),
            port: 1080,
            username: None,
            credential: credential.map(str::to_owned),
        };
        let gateway = |host: &str, credential: Option<&str>, same_user| {
            let mut e = e.clone();
            e.desktop.gateway = Some(myxterm_sessions::RdpGateway {
                host: host.into(),
                same_user,
                credential: credential.map(str::to_owned),
                ..Default::default()
            });
            of(&e)
        };
        assert_ne!(gateway("gw-a", None, false), place);
        assert_ne!(gateway("gw-a", None, false), gateway("gw-b", None, false));
        assert_ne!(gateway("gw-a", None, false), gateway("gw-a", None, true));
        assert_eq!(
            gateway("gw-a", None, false),
            gateway("GW-A", Some("c-2"), false)
        );
        let moved: [Edit; 7] = [
            |e| e.host = "10.0.0.6".into(),
            |e| e.port = Some(2222),
            |e| e.user = Some("root".into()),
            |e| e.jump = Some("ops@gw-a.lab".into()),
            |e| e.ssh.proxy_command = vec!["nc".into()],
            |e| e.kind = Kind::Rdp,
            |e| e.desktop.tunnel_via = Some("s-1".into()),
        ];
        for (n, edit) in moved.iter().enumerate() {
            let mut e = e.clone();
            edit(&mut e);
            assert_ne!(of(&e), place, "moved {n}");
        }
        let through = |p| {
            let mut e = e.clone();
            e.ssh.proxy = Some(p);
            of(&e)
        };
        assert_ne!(through(proxy("proxy-a", None)), place);
        assert_ne!(
            through(proxy("proxy-a", None)),
            through(proxy("proxy-b", None))
        );
        assert_eq!(
            through(proxy("proxy-a", None)),
            through(proxy("PROXY-A", Some("c-2")))
        );
    }
}
