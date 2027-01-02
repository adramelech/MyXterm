//! Where a saved session leads: the machine and the way to it. A saved login belongs to both. The same private address
//! behind another gateway or proxy is another machine (GHSA-46cm-f6wh-mw2h).

use crate::terminal_view::Identity;
use myxterm_sessions::{
    Engine, Entry, Kind, Offer, Origin, ProxyKind, RdpNla, Resolved, SessionsNow, SshOptions,
};
use myxterm_sshterm::broker::Still;
use std::collections::{HashMap, HashSet};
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
    let through = |via: &Option<Box<crate::telnet_via::Through>>| {
        via.iter().flat_map(|v| v.stops()).any(|stop| {
            crate::connect::parse_destination(stop).is_ok_and(|(_, host, port)| ssh(&host, port))
        })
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
        Identity::Telnet { host, port, via } => {
            let usual = myxterm_sessions::TELNET_PORT;
            saved(Kind::Telnet, host, Some(*port), usual) || through(via)
        }
        // The port says only which of the two protocols it is, not which machine: the host alone counts.
        Identity::Rlogin(p) => saved(Kind::Rlogin, &p.host, None, p.port) || through(&p.via),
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

/// Another saved session that leads to the same computer the same way, and its own login (issue #539).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Twin {
    pub(crate) session: String,
    pub(crate) name: String,
    pub(crate) credential: String,
    pub(crate) prod: bool,
}

/// The saved sessions whose login could be offered to `e`, which has none: same kind and engine, same computer, same way,
/// same account. A folder's login is no such login: that one is agreed to by itself (SESS-002). Without a user in `e` a
/// remote desktop's twins may have any; the caller offers one only when there is a single account.
pub(crate) fn twins(e: &Entry) -> Vec<Twin> {
    now().map_or_else(Vec::new, |now| now.look(|all| twins_in(e, all)))
}

/// [`twins`] of many sessions, in their order: one table of the saved sessions instead of a walk over all for each.
pub(crate) fn twins_all(sessions: &[&Entry]) -> Vec<Vec<Twin>> {
    now().map_or_else(Vec::new, |now| now.look(|all| twins_of_all(sessions, all)))
}

fn twins_of_all(sessions: &[&Entry], all: &[Entry]) -> Vec<Vec<Twin>> {
    if let [one] = sessions {
        return vec![twins_in(one, all)];
    }
    // Coarser than `is_twin`, which decides: sessions apart here are never twins.
    let key = |e: &Entry| {
        let usual = if e.kind == Kind::Rdp {
            myxterm_sessions::RDP_PORT
        } else {
            22
        };
        let host = e.host.trim().to_ascii_lowercase();
        (host, e.port.unwrap_or(usual))
    };
    let mut table: HashMap<(String, u16), Vec<&Entry>> = HashMap::new();
    for t in all.iter().filter(|t| lends(t)) {
        table.entry(key(t)).or_default().push(t);
    }
    (sessions.iter())
        .map(|e| match table.get(&key(e)) {
            Some(near) if takes(e) => twins_among(e, near.iter().copied()),
            _ => Vec::new(),
        })
        .collect()
}

fn twins_in(e: &Entry, all: &[Entry]) -> Vec<Twin> {
    if !takes(e) {
        return Vec::new();
    }
    twins_among(e, all.iter().filter(|t| lends(t)))
}

/// Whether anything could be offered to `e`: not to a host that isn't saved here, nor where the person wants to be asked
/// each time (#465), nor before a team's session was agreed to, as with a folder's login.
fn takes(e: &Entry) -> bool {
    is_saved(e)
        && matches!(e.kind, Kind::Ssh | Kind::Rdp)
        && !e.ssh.ask_sign_in
        && !team_asks(e)
        && !shared_address(e.host.trim())
}

/// Whether `t` has a login that could be offered to another session.
fn lends(t: &Entry) -> bool {
    matches!(t.kind, Kind::Ssh | Kind::Rdp) && t.credential.is_some() && !team_asks(t)
}

fn team_asks(e: &Entry) -> bool {
    (e.team.as_ref()).is_some_and(|t| t.ask != myxterm_sessions::Ask::No)
}

fn twins_among<'a>(e: &Entry, near: impl Iterator<Item = &'a Entry>) -> Vec<Twin> {
    let host = e.host.trim();
    // The cheap looks first: this may run over every saved session.
    near.filter(|t| t.kind == e.kind && t.id != e.id)
        .filter(|t| t.host.trim().eq_ignore_ascii_case(host))
        .filter(|t| is_twin(e, t))
        .filter_map(|t| {
            Some(Twin {
                session: t.id.clone(),
                name: t.name.clone(),
                credential: Resolved::own(t).credential?,
                prod: t.is_prod(),
            })
        })
        .collect()
}

/// This computer's own address: behind `127.0.0.1:port` a forward leads to one computer today and to another tomorrow, so
/// two sessions with it say nothing about being the same one.
fn shared_address(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost"
        || name.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| {
            let ip = ip.to_canonical();
            ip.is_loopback() || ip.is_unspecified()
        })
}

fn is_twin(e: &Entry, t: &Entry) -> bool {
    let user = |e: &Entry| {
        let user = e.user.as_deref().map(str::trim).filter(|u| !u.is_empty());
        // Windows' names don't care about capitals.
        let windows = e.kind == Kind::Rdp;
        user.map(|u| {
            if windows {
                u.to_lowercase()
            } else {
                u.to_string()
            }
        })
    };
    let (own, other) = (user(e), user(t));
    let same_user = own == other || (e.kind == Kind::Rdp && own.is_none());
    let mut there = t.clone();
    there.user.clone_from(&e.user);
    // Kept for a session that insists on NLA: not for one that would take less from the server.
    let weaker =
        e.kind == Kind::Rdp && t.desktop.nla == RdpNla::Require && e.desktop.nla != RdpNla::Require;
    same_user && !weaker && t.ssh.engine() == e.ssh.engine() && of(&there) == of(e)
}

/// Whether the login of `twin` may still go out for `e`: both sessions lead where they led when it was offered, `twin`'s is
/// still that login, and `e` got no other one meanwhile.
pub(crate) fn still_twin(e: &Entry, twin: &Twin) -> Still {
    let (e, twin) = (e.clone(), twin.clone());
    Still::new(move || twin_holds(now(), &e, &twin))
}

/// [`still_twin`] with the sessions as they are now; without them nothing goes out.
fn twin_holds(now: Option<SessionsNow>, e: &Entry, twin: &Twin) -> bool {
    now.is_some_and(|now| {
        now.look(|all| {
            let e_now = all.iter().find(|n| n.id == e.id);
            e_now.is_some_and(|n| {
                of(n) == of(e)
                    && n.ssh.engine() == e.ssh.engine()
                    && (n.credential.is_none() || n.credential.as_ref() == Some(&twin.credential))
                    && twins_in(n, all)
                        .iter()
                        .any(|t| t.session == twin.session && t.credential == twin.credential)
            })
        })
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
        Kind::Rlogin => Some(e.rlogin.default_port()),
        Kind::Vnc | Kind::Local | Kind::Serial | Kind::Web | Kind::Ftp | Kind::S3 => None,
    });
    let more = match e.kind {
        // The name this side gives and the command decide what happens there.
        Kind::Rlogin => format!("{:?}", (&e.rlogin.local_user, e.rlogin.command())),
        _ => String::new(),
    };
    format!(
        "{:?}{more}",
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
        // Another session's login (issue #539): offered as long as both sessions lead there and it is still that one's.
        let mut twin = Entry {
            name: "db again".into(),
            credential: None,
            ..e.clone()
        };
        twin.id = String::new();
        twin.id = store.add(twin.clone()).expect("add");
        let twin = store.get(&twin.id).expect("session").clone();
        let from = twins(&twin);
        assert_eq!(from.len(), 1);
        assert_eq!((&*from[0].name, &*from[0].credential), ("db", "c-1"));
        let still_offered = still_twin(&twin, &from[0]);
        assert!(still_offered.holds());
        assert!(twin_holds(Some(store.now()), &twin, &from[0]));
        assert!(
            !twin_holds(None, &twin, &from[0]),
            "no sessions file was read"
        );
        let other_engine: Edit = |e| {
            e.ssh.engine = Some(match e.ssh.engine() {
                Engine::Builtin => Engine::System,
                Engine::System => Engine::Builtin,
            })
        };
        let edits: [(bool, bool, Edit); 13] = [
            (false, true, |e| e.name = "renamed".into()),
            (false, false, |e| e.host = "10.0.0.6".into()),
            (false, false, |e| e.credential = Some("c-2".into())),
            (false, false, |e| e.credential = None),
            (true, true, |e| e.name = "renamed too".into()),
            (true, false, |e| e.port = Some(2222)),
            (true, false, |e| e.credential = Some("c-2".into())),
            // What "always" saves: the connection it was pressed for goes on.
            (true, true, |e| e.credential = Some("c-1".into())),
            // Asks who signs in each time, on either side (#465).
            (true, false, |e| e.ssh.ask_sign_in = true),
            (false, false, |e| e.ssh.ask_sign_in = true),
            (true, false, |e| e.user = Some("root".into())),
            (false, false, |e| e.user = Some("root".into())),
            (false, false, |e| e.user = None),
        ];
        let engine: [(bool, bool, Edit); 2] =
            [(true, false, other_engine), (false, false, other_engine)];
        // The App Store edition has one SSH engine: there is no other to change to.
        let engine = engine.iter().filter(|_| !crate::edition::STORE);
        for (n, (own, holds, edit)) in edits.iter().chain(engine).enumerate() {
            let was = if *own { &twin } else { &e };
            let mut now = was.clone();
            edit(&mut now);
            store.update(now).expect("update");
            assert_eq!(still_offered.holds(), *holds, "twin edit {n}");
            store.update(was.clone()).expect("back");
            assert!(still_offered.holds(), "twin back {n}");
        }
        store.remove(&e.id).expect("remove");
        assert!(!still.holds() && !still_offered.holds(), "deleted");
        let host = Entry {
            origin: Origin::SshConfig,
            ..e
        };
        assert!(
            super::still(&host, "c-1").holds(),
            "nothing here can edit it"
        );
    }

    /// "Run on" with 5,000 sessions without a login, and 5,000 others that have one, each at the same address as one of
    /// them: 50 million looks when every session walks over all.
    #[test]
    fn many_sessions_look_for_their_twins_in_one_table() {
        let session = |n: usize, login: bool| {
            let mut e = Entry {
                id: format!("s-{n}-{login}"),
                host: format!("host-{n}.lab"),
                user: Some("ops".into()),
                credential: login.then(|| format!("c-{n}")),
                ..Entry::default()
            };
            e.ssh.engine = Some(Engine::Builtin);
            e
        };
        let (count, few) = (5_000, 50);
        let all: Vec<Entry> = (0..count)
            .flat_map(|n| [session(n, false), session(n, true)])
            .collect();
        let asked: Vec<&Entry> = all.iter().filter(|e| e.credential.is_none()).collect();
        let since = std::time::Instant::now();
        let found = twins_of_all(&asked, &all);
        let took = since.elapsed();
        assert!(found.iter().all(|f| f.len() == 1));
        let since = std::time::Instant::now();
        for e in &asked[..few] {
            assert_eq!(twins_in(e, &all).len(), 1);
        }
        let one_by_one = since.elapsed() * (count / few) as u32;
        println!(
            "twins of {count} in {}: {took:?}, one by one {one_by_one:?}",
            all.len()
        );
        assert!(took < one_by_one, "{took:?}, one by one {one_by_one:?}");
    }

    #[test]
    fn only_the_same_computer_way_engine_and_account_is_a_twin() {
        let session = |id: &str| {
            let mut e = Entry {
                id: id.into(),
                name: id.into(),
                host: "db.lab".into(),
                user: Some("ops".into()),
                ..Entry::default()
            };
            // The system's ssh may read another port from ~/.ssh/config: there 22 isn't the same as no port.
            e.ssh.engine = Some(Engine::Builtin);
            e
        };
        let rdp_twin = |e: &Entry| Entry {
            kind: Kind::Rdp,
            ..e.clone()
        };
        let e = session("new");
        let mut good = session("old");
        good.credential = Some("c-1".into());
        let names = |e: &Entry, t: Entry| {
            let found = twins_in(e, &[e.clone(), t]);
            found.into_iter().map(|t| t.credential).collect::<Vec<_>>()
        };
        assert_eq!(names(&e, good.clone()), ["c-1"]);
        type Edit = fn(&mut Entry);
        let same: [(&str, Edit); 3] = [
            ("capitals and spaces in the host", |t| {
                t.host = " DB.LAB ".into()
            }),
            ("the usual port written out", |t| t.port = Some(22)),
            ("folder and environment", |t| {
                t.folder = vec!["Rack".into()];
                t.environment = Some("PROD".into());
            }),
        ];
        for (what, edit) in same {
            let mut t = good.clone();
            edit(&mut t);
            assert_eq!(names(&e, t), ["c-1"], "{what}");
        }
        let other: [(&str, Edit); 9] = [
            ("host", |t| t.host = "db2.lab".into()),
            ("port", |t| t.port = Some(2222)),
            ("user", |t| t.user = Some("root".into())),
            ("capitals in an SSH user", |t| t.user = Some("OPS".into())),
            ("no user", |t| t.user = None),
            ("way", |t| t.jump = Some("ops@gw.lab".into())),
            ("kind", |t| t.kind = Kind::Rdp),
            ("engine", |t| {
                t.ssh.engine = Some(match t.ssh.engine() {
                    Engine::Builtin => Engine::System,
                    Engine::System => Engine::Builtin,
                })
            }),
            ("no login", |t| t.credential = None),
        ];
        for (what, edit) in other {
            // The App Store edition has one SSH engine.
            if crate::edition::STORE && what == "engine" {
                continue;
            }
            let mut t = good.clone();
            edit(&mut t);
            assert!(names(&e, t).is_empty(), "{what}");
        }
        // This computer's own address may lead anywhere tomorrow; one that only looks like it doesn't.
        for (host, offered) in [
            ("localhost", false),
            ("LOCALHOST.", false),
            ("127.0.0.1", false),
            ("127.8.0.1", false),
            ("::1", false),
            ("[::1]", false),
            ("::ffff:127.0.0.1", false),
            ("0.0.0.0", false),
            ("128.0.0.1", true),
            ("localhost.lab", true),
        ] {
            let (mut here, mut there) = (e.clone(), good.clone());
            (here.host, there.host) = (host.into(), host.into());
            assert_eq!(names(&here, there).len(), usize::from(offered), "{host}");
        }
        // The table for many sessions says what the walk over all of them says.
        let mut others = [good.clone(), good.clone(), rdp_twin(&good), good.clone()];
        for (n, t) in others.iter_mut().enumerate() {
            (t.id, t.credential) = (format!("o-{n}"), Some(format!("c-{n}")));
        }
        others[1].port = Some(22);
        others[3].port = Some(2222);
        let mut on_2222 = e.clone();
        on_2222.port = Some(2222);
        let rdp_e = rdp_twin(&e);
        let asked = [&e, &on_2222, &rdp_e];
        let many = twins_of_all(&asked, &others);
        for (e, found) in asked.iter().zip(&many) {
            assert_eq!(*found, twins_in(e, &others));
        }
        assert_eq!(many.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1, 1]);
        // A team's session nobody agreed to yet, on either side.
        let team = |mut e: Entry, ask| {
            e.team = Some(myxterm_sessions::TeamMark {
                ask,
                ..Default::default()
            });
            e
        };
        use myxterm_sessions::Ask;
        for (ask, offered) in [(Ask::No, 1), (Ask::New, 0), (Ask::Changed, 0)] {
            assert_eq!(names(&team(e.clone(), ask), good.clone()).len(), offered);
            assert_eq!(names(&e, team(good.clone(), ask)).len(), offered);
        }
        // Asked each time, or not saved here: nothing is offered.
        let mut asks = e.clone();
        asks.ssh.ask_sign_in = true;
        assert!(names(&asks, good.clone()).is_empty());
        let host = Entry {
            origin: Origin::SshConfig,
            ..e.clone()
        };
        assert!(names(&host, good.clone()).is_empty());
        // Remote desktops: names without capitals; without a user the caller looks at every account.
        let rdp = |e: &Entry, user: Option<&str>| Entry {
            kind: Kind::Rdp,
            user: user.map(Into::into),
            ..e.clone()
        };
        let win = rdp(&good, Some("LAB\\Ops"));
        assert_eq!(names(&rdp(&e, Some("lab\\ops")), win.clone()), ["c-1"]);
        assert_eq!(names(&rdp(&e, None), win.clone()), ["c-1"]);
        // One that insists on NLA gives nothing to one that doesn't; the other way round is fine.
        let strict = |mut e: Entry| {
            e.desktop.nla = RdpNla::Require;
            e
        };
        let (any, own) = (rdp(&e, Some("lab\\ops")), strict(win.clone()));
        assert!(names(&any, own.clone()).is_empty());
        assert_eq!(names(&strict(any.clone()), own), ["c-1"]);
        assert_eq!(names(&strict(any), win.clone()), ["c-1"]);
        assert!(names(&rdp(&e, Some("admin")), win).is_empty());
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
