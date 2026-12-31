//! VNC and Telnet through a saved SSH session with the built-in engine, instead of the system's `ssh -W`: no program is
//! started, and the list of server keys is MyXterm's own, which its SSH tabs write. The rules stay: keys and the agent only,
//! nothing is asked, and a server whose key isn't saved yet is refused.

use myxterm_sessions::Entry;
use myxterm_sshterm::tunnel::MakeAttempt;
use myxterm_tunnels::stdio::StdioChild;
use myxterm_tunnels::{Kind, Tunnel, Via};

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
    let mut all = vec![v.clone()];
    all.extend(sessions.iter().filter(|e| e.id != v.id).cloned());
    let t = Tunnel::new(&v.name, Kind::Local, 0, Via::Session(v.id.clone()));
    Ok(Way(crate::ssh_tab::tunnel_plan(&t, &all)?.automatic()))
}

/// Starts connecting to `host:port` as the SSH server reaches it. Failures come through the stream, like ssh's own.
pub(crate) fn open(way: &Way, host: &str, port: u16) -> std::io::Result<StdioChild> {
    // As for ssh: brackets are how an IPv6 address is written, not part of it.
    let host = host.trim();
    let host = (host.strip_prefix('['))
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    #[cfg(unix)]
    return myxterm_sshterm::inside::open(way.0.clone(), host, port);
    #[cfg(not(unix))]
    {
        let _ = (&way.0, host, port);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use myxterm_tunnels::stdio::{SshFailure, Unreachable, ssh_failure};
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

    /// The two users of `ssh -W` ask for the built-in way first.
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
        assert_eq!(found, ["telnet_via.rs", "vnc_view.rs"]);
    }
}
