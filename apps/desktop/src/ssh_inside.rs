//! RDP, VNC and Telnet through a saved SSH session: which client carries the stream, and how it is started.
//!
//! A remote desktop's tab ([`how`]) follows the session: MyXterm's own engine where the session has it, and then its
//! questions (host key, password, one-time code) come in the tab ([`crate::remote_view::sign_in`]); the system's `ssh -W`,
//! which asks nothing, where the session has that one. A session that never chose starts with the system's, whose
//! `~/.ssh/config` may be what leads there, and goes on with MyXterm's own where that can't sign in or doesn't know the
//! server's key: each has its own list of server keys, and a key that *changed* is never tried another way.
//!
//! Telnet ([`way`]): the built-in engine only in the Mac App Store edition; keys and the agent only, nothing is asked, and a
//! server whose key isn't saved yet is refused.

use crate::ssh_tab::TunnelPlan;
use myxterm_sessions::{Engine, Entry, Kind as Session};
use myxterm_sshterm::tunnel::MakeAttempt;
use myxterm_tunnels::stdio::StdioChild;
use myxterm_tunnels::stdio::relay::{Outcome, RelayTunnel};
use myxterm_tunnels::stdio::{Lost, SshFailure, Unreachable};
use myxterm_tunnels::{Kind, SshVia, Tunnel, Via};
use myxterm_vnc::policy::{SshReach, TunnelEnd, TunnelLost, jump_refused};

/// The Mac App Store edition starts no ssh; elsewhere the system's carries these streams.
const BUILT_IN: bool = crate::edition::STORE;

/// How to sign in to one SSH session, read when the session was: a retry keeps it.
#[derive(Clone)]
pub(crate) struct Way(MakeAttempt);

impl std::fmt::Debug for Way {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Way")
    }
}

/// The way through `v`; `None` where the system's ssh carries it. `sessions`: for the key files of its jump
/// hosts' own sessions.
pub(crate) fn way(v: &Entry, sessions: &[Entry]) -> Result<Option<Way>, String> {
    if !BUILT_IN {
        return Ok(None);
    }
    made(v, sessions).map(Some)
}

fn made(v: &Entry, sessions: &[Entry]) -> Result<Way, String> {
    Ok(Way(plan(v, sessions)?.automatic()))
}

/// The sign-in of session `v` for one stream, without its forwards, its shell and its X11.
pub(crate) fn plan(v: &Entry, sessions: &[Entry]) -> Result<TunnelPlan, String> {
    let mut all = vec![v.clone()];
    all.extend(sessions.iter().filter(|e| e.id != v.id).cloned());
    let t = Tunnel::new(&v.name, Kind::Local, 0, Via::Session(v.id.clone()));
    crate::ssh_tab::tunnel_plan(&t, &all)
}

/// Who carries a remote desktop's stream through a saved SSH session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum How {
    /// The system's `ssh -W`. `then_own`: nobody chose it, so where it could only ask, MyXterm's own goes on.
    System { carrier: SshVia, then_own: bool },
    /// MyXterm's own engine, as in a tab of that session.
    Own,
}

impl How {
    /// Whether this end of the system's ssh is one that MyXterm's own sign-in may still get past.
    pub(crate) fn goes_on(&self, end: TunnelEnd) -> bool {
        matches!(self, How::System { then_own: true, .. })
            && matches!(
                end,
                TunnelEnd::AuthFailed | TunnelEnd::HostKeyUnknown | TunnelEnd::SshMissing
            )
    }
}

/// Which client carries a desktop's stream through `v`, or why none can. `portable`: this install keeps its data next to
/// the app.
pub(crate) fn how(v: Option<&Entry>, portable: bool) -> Result<How, TunnelEnd> {
    how_on(v, portable, cfg!(windows), BUILT_IN)
}

fn how_on(
    v: Option<&Entry>,
    portable: bool,
    windows: bool,
    own_only: bool,
) -> Result<How, TunnelEnd> {
    let v = v.ok_or(TunnelEnd::ViaMissing)?;
    if v.kind != Session::Ssh {
        return Err(TunnelEnd::ViaNotSsh);
    }
    if v.ssh.ask_sign_in || crate::connect::seen_once(v).is_err() {
        return Err(TunnelEnd::ViaAsks);
    }
    let chosen = v.ssh.engine.filter(|_| !own_only);
    if own_only || chosen == Some(Engine::Builtin) || chosen.is_none() && windows {
        return Ok(How::Own);
    }
    let then_own = chosen.is_none();
    match system_carrier(v, portable, windows) {
        // The system's ssh can't use a saved password or passphrase.
        Ok(_) if then_own && v.credential.is_some() => Ok(How::Own),
        Ok(carrier) => Ok(How::System { carrier, then_own }),
        Err(_) if then_own => Ok(How::Own),
        Err(e) => Err(e),
    }
}

/// `v` for the system's ssh (reviews VNC-TUNNEL-R1 M9, VNC-TUNNEL-R2 S4).
fn system_carrier(v: &Entry, portable: bool, windows: bool) -> Result<SshVia, TunnelEnd> {
    // ssh would connect around the proxy.
    if v.ssh.proxy.is_some() || !v.ssh.proxy_command.is_empty() {
        return Err(TunnelEnd::ViaProxied);
    }
    let jump = v.jump.as_deref().is_some_and(|j| !j.trim().is_empty());
    if let Some(w) = jump_refused(windows, portable, jump) {
        return Err(TunnelEnd::ViaJump(w));
    }
    SshVia::from_entry(v).map_err(|_| TunnelEnd::ViaAsks)
}

/// A failure before the stream was open, as the cards know it.
pub(crate) fn tunnel_end(f: SshFailure, status: Option<i32>) -> TunnelEnd {
    match f {
        SshFailure::HostKeyUnknown => TunnelEnd::HostKeyUnknown,
        SshFailure::HostKeyChanged => TunnelEnd::HostKeyChanged,
        SshFailure::AuthFailed => TunnelEnd::AuthFailed,
        SshFailure::ForwardClosed => TunnelEnd::ForwardClosed,
        SshFailure::Unreachable(u) => TunnelEnd::SshUnreachable(match u {
            Unreachable::NotFound => SshReach::NotFound,
            Unreachable::Refused => SshReach::Refused,
            Unreachable::TimedOut => SshReach::TimedOut,
            Unreachable::NoRoute => SshReach::NoRoute,
            Unreachable::NoReason => SshReach::NoReason,
        }),
        SshFailure::RefusedOptions => TunnelEnd::SshRefusedOptions,
        SshFailure::Other => TunnelEnd::Other(status),
    }
}

/// How a tab's stream ended, when it did and the tab's helper has nothing of its own to say about it; with ssh's last
/// lines, for the details only.
pub(crate) fn ended(t: &RelayTunnel) -> Option<(TunnelEnd, Vec<String>)> {
    let (end, lines) = match t.outcome()? {
        // It ended cleanly after server bytes: the helper got the end of the stream and reports it itself.
        Outcome::Clean => return None,
        Outcome::NoServerByte => (TunnelEnd::ForwardClosed, Vec::new()),
        Outcome::NoAnswer => (TunnelEnd::NoAnswer, Vec::new()),
        Outcome::Failed {
            failure,
            status,
            lines,
        } => (tunnel_end(failure, status), lines),
        Outcome::Died { how, lines } => (
            TunnelEnd::Died(match how {
                Lost::StoppedAnswering => TunnelLost::StoppedAnswering,
                Lost::ClosedByServer => TunnelLost::ClosedByServer,
                Lost::Lost => TunnelLost::Lost,
            }),
            lines,
        ),
    };
    let lines = if lines.is_empty() { t.lines() } else { lines };
    Some((end, lines))
}

/// Why the system's ssh didn't start.
pub(crate) enum NotStarted {
    Missing,
    /// This session can't be handed to ssh.
    Session(String),
    Failed(std::io::Error),
}

/// The system's `ssh -W` through `carrier` to `host:port`.
pub(crate) fn start_system(
    program: Option<&std::path::Path>,
    carrier: &SshVia,
    host: &str,
    port: u16,
) -> Result<StdioChild, NotStarted> {
    use myxterm_tunnels::stdio::{known_hosts_option, spawn_stdio, stdio_args};
    let program = program.ok_or(NotStarted::Missing)?;
    let session = |e: String| NotStarted::Session(e);
    let known = known_hosts_option().map_err(|e| session(e.to_string()))?;
    let args =
        stdio_args(carrier, host, port, known.as_deref()).map_err(|e| session(e.to_string()))?;
    spawn_stdio(program, &args).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => NotStarted::Missing,
        _ => NotStarted::Failed(e),
    })
}

/// Starts connecting to `host:port` as the SSH server reaches it. Failures come through the stream, like ssh's own.
pub(crate) fn open(way: &Way, host: &str, port: u16) -> std::io::Result<StdioChild> {
    myxterm_sshterm::inside::open(way.0.clone(), bare(host), port)
}

/// As for ssh: brackets are how an IPv6 address is written, not part of it.
pub(crate) fn bare(host: &str) -> &str {
    let host = host.trim();
    (host.strip_prefix('['))
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_tunnels::stdio::ssh_failure;
    use std::io::Read;
    use std::time::Duration;

    /// The way is the built-in engine's, with the saved session's own server; its failure reaches the cards in the
    /// words they know. A closed port: no server is needed. The sign-in and the bytes are tested in
    /// `crates/sshterm/tests/inside.rs`.
    #[test]
    fn a_session_through_ssh_is_carried_by_the_built_in_engine() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
        let port = free.local_addr().expect("address").port();
        drop(free);
        let mut v = Entry {
            id: "gate".into(),
            name: "gate".into(),
            host: "127.0.0.1".into(),
            port: Some(port),
            user: Some("nobody".into()),
            ..Entry::default()
        };
        // Whatever the session asks for: there is one engine here.
        v.ssh.engine = Some(myxterm_sessions::Engine::System);
        let way = made(&v, &[]).expect("a way");
        let mut child = open(&way, "[::1]", 5900).expect("started");
        let mut said = String::new();
        child.stderr.read_to_string(&mut said).expect("read");
        let lines: Vec<String> = said.lines().map(str::to_string).collect();
        assert_eq!(
            ssh_failure(&lines, Some(255)),
            SshFailure::Unreachable(Unreachable::Refused),
            "{said}"
        );
        let end = child.guard.wait_exit(Duration::from_secs(10));
        assert_eq!(end.and_then(|s| s.code()), Some(255));
    }

    /// PROTO-113: a desktop goes the way its SSH session goes; the system's ssh only where the session has it, and only a
    /// session that never chose goes on with MyXterm's own, never past a changed key.
    #[test]
    fn a_desktop_goes_the_way_its_ssh_session_goes() {
        let v = Entry {
            id: "gate".into(),
            name: "gate".into(),
            host: "gate.example.test".into(),
            ..Entry::default()
        };
        let on = |v: &Entry, windows, store| how_on(Some(v), false, windows, store);
        let mut own = v.clone();
        own.ssh.engine = Some(Engine::Builtin);
        let mut system = v.clone();
        system.ssh.engine = Some(Engine::System);

        for windows in [false, true] {
            assert_eq!(on(&own, windows, false), Ok(How::Own));
            assert!(matches!(
                on(&system, windows, false),
                Ok(How::System {
                    then_own: false,
                    ..
                })
            ));
            // The Mac App Store edition starts no program.
            assert_eq!(on(&system, windows, true), Ok(How::Own));
        }
        assert_eq!(on(&v, true, false), Ok(How::Own));
        let unset = on(&v, false, false).unwrap();
        assert!(matches!(unset, How::System { then_own: true, .. }));
        assert!(unset.goes_on(TunnelEnd::AuthFailed));
        assert!(unset.goes_on(TunnelEnd::HostKeyUnknown));
        assert!(!unset.goes_on(TunnelEnd::HostKeyChanged));
        assert!(!unset.goes_on(TunnelEnd::ForwardClosed));
        assert!(
            !on(&system, false, false)
                .unwrap()
                .goes_on(TunnelEnd::AuthFailed)
        );

        // A saved password, a proxy, and a jump host on Windows are for MyXterm's own.
        let mut saved = v.clone();
        saved.credential = Some("c1".into());
        assert_eq!(on(&saved, false, false), Ok(How::Own));
        for e in [&v, &system] {
            let mut proxied = e.clone();
            proxied.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
            let mut jumps = e.clone();
            jumps.jump = Some("hop.example.test".into());
            assert!(matches!(on(&jumps, false, false), Ok(How::System { .. })));
            if e.ssh.engine.is_none() {
                assert_eq!(on(&proxied, false, false), Ok(How::Own));
                assert_eq!(on(&jumps, true, false), Ok(How::Own));
            } else {
                assert_eq!(on(&proxied, false, false), Err(TunnelEnd::ViaProxied));
                assert!(matches!(
                    on(&jumps, true, false),
                    Err(TunnelEnd::ViaJump(_))
                ));
            }
        }

        assert_eq!(
            how_on(None, false, false, false),
            Err(TunnelEnd::ViaMissing)
        );
        let mut rdp = v.clone();
        rdp.kind = Session::Rdp;
        assert_eq!(on(&rdp, false, false), Err(TunnelEnd::ViaNotSsh));
        let mut asks = own;
        asks.ssh.ask_sign_in = true;
        assert_eq!(on(&asks, false, false), Err(TunnelEnd::ViaAsks));
    }

    /// The users of `ssh -W` ask for the built-in way first; the desktops' own rule is [`how`].
    #[test]
    fn every_carrier_asks_for_the_built_in_way() {
        let mut found = Vec::new();
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).expect("src") {
            let p = f.expect("entry").path();
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let name = p.file_name().expect("name").to_string_lossy().into_owned();
            if name == "ssh_inside.rs" {
                continue;
            }
            // Test code may start a stand-in for ssh.
            let code = text.split("\nmod tests {").next().unwrap_or_default();
            if code.contains("spawn_stdio(") {
                assert!(code.contains("ssh_inside::open("), "{name}");
                found.push(name);
            }
        }
        found.sort();
        assert_eq!(found, ["telnet_via.rs"]);
    }
}
