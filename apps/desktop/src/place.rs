//! Where a saved session leads: the machine and the way to it. A saved login belongs to both. The same private address
//! behind another gateway or proxy is another machine (GHSA-46cm-f6wh-mw2h).

use crate::terminal_view::Identity;
use myxterm_sessions::{
    Engine, Entry, Kind, Offer, Origin, ProxyKind, Resolved, SessionsNow, SshOptions,
};
use myxterm_sshterm::broker::Still;
use std::collections::HashSet;
use std::sync::RwLock;

/// The saved sessions of this run.
static NOW: RwLock<Option<SessionsNow>> = RwLock::new(None);

/// The sessions file was read: from now on [`still`] looks there.
pub(crate) fn follow(sessions: SessionsNow) {
    *NOW.write().unwrap_or_else(|p| p.into_inner()) = Some(sessions);
}

fn now() -> Option<SessionsNow> {
    NOW.read().unwrap_or_else(|p| p.into_inner()).clone()
}

/// What signs session `e` in, with what its folders give (SESS-002), as the file has it now. Everything that connects a
/// saved session asks here and never the session itself: [`still`] looks at the same just before a login is sent.
///
/// `e` is the caller's copy. When the saved session leads elsewhere by now, or is gone, the copy's own values are
/// returned, without a folder's: [`still`] refuses those.
pub(crate) fn signs(e: &Entry) -> Resolved {
    signs_on(e, e.ssh.engine())
}

/// [`signs`] for a connection on `engine`, whatever the session says: a tunnel runs a session of the system's ssh on the
/// built-in one, and a tab stays on its engine when the session is edited. The system's ssh may go elsewhere by its own
/// config, so what the person agreed to take from a folder holds for the engine it was agreed for.
pub(crate) fn signs_on(e: &Entry, engine: Engine) -> Resolved {
    let now = is_saved(e).then(now).flatten();
    signs_as(e, engine, now.and_then(|now| now.resolved(&e.id)))
}

/// [`signs`] for many sessions, in their order, all from one look at the file.
pub(crate) fn signs_all<'a>(
    all: impl IntoIterator<Item = &'a Entry>,
) -> Vec<(&'a Entry, Resolved)> {
    let all: Vec<&Entry> = all.into_iter().collect();
    let ids = all.iter().filter(|e| is_saved(e)).map(|e| e.id.as_str());
    let mut now = now().map_or_else(Default::default, |now| now.resolved_all(ids));
    (all.into_iter())
        .map(|e| (e, signs_as(e, e.ssh.engine(), now.remove(&e.id))))
        .collect()
}

/// What the person has to agree to before `e` takes it from its folder, with the session and its sign-in from the same
/// state of the file. `None` as well when the saved session leads elsewhere than `e`.
pub(crate) fn offered(e: &Entry) -> Option<(Entry, Resolved, Offer)> {
    let found = is_saved(e).then(now).flatten()?.offered(&e.id)?;
    (of(&found.0) == of(e)).then_some(found)
}

/// Saved session `id` as the file has it now.
pub(crate) fn saved(id: &str) -> Option<Entry> {
    now()?.get(id)
}

/// Where the saved PROD sessions are. A list that is agreed to at once treats every session that leads there, or goes
/// through there, as PROD, as a tunnel does (`ssh_tab::tunnel_prod`): the same machine may be saved twice.
#[derive(Default)]
pub(crate) struct ProdPlaces(HashSet<(String, u16)>);

impl ProdPlaces {
    pub(crate) fn of(sessions: &[Entry]) -> ProdPlaces {
        let prod = sessions
            .iter()
            .filter(|e| matches!(e.kind, Kind::Ssh | Kind::Rdp) && e.is_prod());
        ProdPlaces(prod.map(Self::at).collect())
    }

    /// The same, of the sessions as the file has them now.
    pub(crate) fn now() -> ProdPlaces {
        now().map_or_else(Default::default, |now| now.look(Self::of))
    }

    fn at(e: &Entry) -> (String, u16) {
        let port = match e.kind == Kind::Rdp {
            true => myxterm_sessions::RDP_PORT,
            false => 22,
        };
        (e.host.trim().to_ascii_lowercase(), e.port.unwrap_or(port))
    }

    /// Whether `e` is PROD, or its machine or a hop on the way is a PROD session's. `session` finds the one that a remote
    /// desktop goes through.
    pub(crate) fn leads(&self, e: &Entry, session: &dyn Fn(&str) -> Option<Entry>) -> bool {
        if e.is_prod() {
            return true;
        }
        if self.0.is_empty() {
            return false;
        }
        let hop = |spec: &str| {
            crate::connect::parse_destination(spec.trim()).is_ok_and(|(_, host, port)| {
                (self.0).contains(&(host.to_ascii_lowercase(), port.unwrap_or(22)))
            })
        };
        self.0.contains(&Self::at(e))
            || (e.jump.as_deref()).is_some_and(|j| j.split(',').any(hop))
            || (e.desktop.tunnel_via.as_deref())
                .and_then(session)
                .is_some_and(|via| self.leads(&via, &|_| None))
    }
}

/// Whether a saved PROD session is where terminal `at` leads, or at a hop on the way there, whatever the terminal's own
/// session says, if it has one. The file may have to be read: for a click, never for a frame.
pub(crate) fn leads_to_prod(at: &Identity) -> bool {
    now().is_some_and(|now| now.any(|all| leads_to_one(at, all)))
}

fn leads_to_one(at: &Identity, all: &[Entry]) -> bool {
    // `port`: `None` where only ~/.ssh/config may know it. Then the host alone counts.
    let saved = |kind, host: &str, port: Option<u16>, usual: u16| {
        all.iter().any(|e| {
            e.kind == kind
                && e.is_prod()
                && myxterm_links::same_host(&e.host, host)
                && port.is_none_or(|p| p == e.port.unwrap_or(usual))
        })
    };
    let ssh = |host: &str, port| {
        [Kind::Ssh, Kind::Mosh]
            .into_iter()
            .any(|kind| saved(kind, host, port, 22))
    };
    match at {
        Identity::Ssh(t) => {
            let known = |port: Option<u16>| port.or(t.is_builtin().then_some(22));
            let mut hops = (t.jump.as_deref().unwrap_or_default().split(','))
                .filter_map(|j| crate::connect::parse_destination(j.trim()).ok());
            ssh(&t.host, known(t.port)) || hops.any(|(_, host, port)| ssh(&host, known(port)))
        }
        Identity::Mosh { label, .. } => {
            crate::connect::parse_destination(label).is_ok_and(|(_, host, port)| ssh(&host, port))
        }
        Identity::Telnet { host, port, .. } => {
            let usual = myxterm_sessions::TELNET_PORT;
            saved(Kind::Telnet, host, Some(*port), usual)
        }
        // No address: this computer, a port that any device may be at, a cluster.
        Identity::Local { .. } | Identity::Serial { .. } | Identity::Pod { .. } => false,
    }
}

fn is_saved(e: &Entry) -> bool {
    !e.id.is_empty() && e.origin == Origin::Saved
}

fn signs_as(e: &Entry, engine: Engine, now: Option<(Entry, Resolved)>) -> Resolved {
    let Some((now, r)) = now.filter(|(now, _)| of(now) == of(e)) else {
        return Resolved::own(e);
    };
    if now.kind == Kind::Ssh && now.ssh.engine() != engine {
        return Resolved::own(&now);
    }
    r
}

/// Whether session `e`, whose login `credential` is about to be used, still leads to the same place and is still signed in
/// with that login, its own or its folder's, when it is asked. For a host that isn't saved here (`~/.ssh/config`) there is
/// nothing that could change.
pub(crate) fn still(e: &Entry, credential: &str) -> Still {
    still_on(e, e.ssh.engine(), credential)
}

/// [`still`] for a sign-in on `engine`, by the rule of [`signs_on`]: a folder's login goes out only on the engine it was
/// agreed for, also when the session was changed, and agreed to again, while the sign-in was under way.
pub(crate) fn still_on(e: &Entry, engine: Engine, credential: &str) -> Still {
    still_as(e, credential, move |now, id| {
        let (e, r) = now.resolved(id)?;
        let login = if e.kind == Kind::Ssh && e.ssh.engine() != engine {
            Resolved::own(&e).credential
        } else {
            r.credential
        };
        Some((e, login))
    })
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

fn still_named(
    e: &Entry,
    credential: &str,
    login: impl Fn(&Entry) -> Option<&str> + Send + Sync + 'static,
) -> Still {
    still_as(e, credential, move |now, id| {
        let e = now.get(id)?;
        let login = login(&e).map(str::to_owned);
        Some((e, login))
    })
}

fn still_as(
    e: &Entry,
    credential: &str,
    look: impl Fn(&SessionsNow, &str) -> Option<(Entry, Option<String>)> + Send + Sync + 'static,
) -> Still {
    if e.id.is_empty() || e.origin != Origin::Saved {
        return Still::default();
    }
    let (id, place, credential) = (e.id.clone(), of(e), credential.to_string());
    Still::new(move || {
        // No sessions file was read in this run: only in tests that have no window.
        now().is_none_or(|now| {
            look(&now, &id)
                .is_some_and(|(e, login)| of(&e) == place && login.as_ref() == Some(&credential))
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
        now().is_none_or(|now| {
            now.get(&id)
                .is_some_and(|e| myxterm_file_login::Target::of(&e).is_ok_and(|t| t == target))
        })
    })
}

/// The environment that the saved session `id` has now, as its file says it: for a view that was opened from it a while
/// ago. `None`: there is none, or no such session.
pub(crate) fn environment(id: &str) -> Option<String> {
    let now = NOW.read().unwrap_or_else(|p| p.into_inner()).clone();
    now?.get(id)?.environment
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
