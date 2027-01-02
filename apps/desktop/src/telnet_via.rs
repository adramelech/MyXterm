//! Telnet through a saved SSH session (TUN-101), for equipment behind a jump server: the system's `ssh -W` carries the
//! stream, as for a VNC tab (ADR-0014 point 13), with no port opened on this computer. SSH protects the way to that
//! server only; from there to the device Telnet stays readable.
//!
//! A session that names an SSH session never connects without it: whatever is wrong with that one is an error here.

use myxterm_l10n::tr;
use myxterm_sessions::{Entry, Kind};
use myxterm_telnet::{Config, Line, Transport};
use myxterm_tunnels::SshVia;
use myxterm_tunnels::stdio::carry::{Carried, CarriedLine, Failure, First, carry};
use myxterm_tunnels::stdio::{self, Lost, SshFailure, Unreachable};
use std::io::{self, Read};
use std::time::Duration;

/// How long to wait for the device's first bytes. A console that says nothing until Enter is open after it.
const FIRST_BYTES: Duration = Duration::from_secs(8);

/// The SSH session a Telnet session goes through.
#[derive(Clone, Debug)]
pub struct Through {
    /// The saved session's id.
    id: String,
    pub name: String,
    ssh: SshVia,
    /// The built-in engine carries it, not the system's ssh.
    inside: Option<crate::ssh_inside::Way>,
}

/// The same way when it is the same session at the same place. What the built-in engine made of it doesn't count.
impl PartialEq for Through {
    fn eq(&self, o: &Through) -> bool {
        self.id == o.id && self.name == o.name && self.ssh == o.ssh
    }
}

impl Eq for Through {}

impl Through {
    /// Whether this is saved session `id`.
    pub fn is_session(&self, id: &str) -> bool {
        self.id == id
    }

    /// Whether both lead through the same server the same way, whatever their names are.
    pub fn same_way(&self, other: &Through) -> bool {
        self.id == other.id && self.ssh == other.ssh
    }

    /// Every part of the way that decides where it leads and who carries it, for a comparison only.
    pub fn leads_to(&self) -> String {
        format!("{}\n{:?}", self.id, self.ssh)
    }

    /// The servers on the way, each `[user@]host[:port]`.
    pub fn stops(&self) -> impl Iterator<Item = &str> {
        let jumps = self.ssh.jump.as_deref().unwrap_or_default().split(',');
        (jumps.map(str::trim).filter(|j| !j.is_empty())).chain([self.ssh.destination.as_str()])
    }

    /// For the identity strip: the session's name and, unless the name says it, where it goes. A name is free text, and
    /// two sessions can have the same.
    pub fn shown(&self) -> String {
        let to = &self.ssh.destination;
        let host = to.rsplit_once('@').map_or(to.as_str(), |(_, h)| h);
        match self.name.contains(host) {
            true => self.name.clone(),
            false => format!("{} ({host})", self.name),
        }
    }
}

/// The `desktop.tunnel_via` of `e`, looked up in `sessions`; `None`: the session connects directly.
pub fn of(e: &Entry, sessions: &[Entry]) -> Result<Option<Box<Through>>, String> {
    crate::connect::seen_once(e)?;
    let Some(id) = e.desktop.tunnel_via.as_deref() else {
        return Ok(None);
    };
    let v = (sessions.iter().find(|v| v.id == id)).ok_or_else(|| {
        tr!("the SSH session it goes through no longer exists. Edit the session.")
    })?;
    let name = v.name.as_str();
    if v.kind != Kind::Ssh {
        return Err(tr!(
            "\"{name}\", which it goes through, isn't an SSH session.",
            name = name
        ));
    }
    crate::connect::seen_once(v)?;
    crate::connect::asks_each_time(v)?;
    // ssh would go around the proxy.
    if v.ssh.proxy.is_some() || !v.ssh.proxy_command.is_empty() {
        return Err(tr!(
            "\"{name}\", which it goes through, uses a proxy. Pick another SSH session.",
            name = name
        ));
    }
    let jump = v.jump.as_deref().is_some_and(|j| !j.trim().is_empty());
    let portable = myxterm_paths::is_portable();
    if myxterm_vnc::policy::jump_refused(cfg!(windows), portable, jump).is_some() {
        return Err(tr!(
            "\"{name}\", which it goes through, uses a jump host. That doesn't work yet on Windows and in a portable install.",
            name = name
        ));
    }
    Ok(Some(Box::new(Through {
        id: v.id.clone(),
        name: name.to_owned(),
        ssh: SshVia::from_entry(v).map_err(|e| e.to_string())?,
        inside: crate::ssh_inside::way(v, sessions)?,
    })))
}

/// Whether both go the same way: renaming the SSH session changes nothing, moving it does.
pub fn same(a: &Option<Box<Through>>, b: &Option<Box<Through>>) -> bool {
    a.as_ref().map(|t| &t.ssh) == b.as_ref().map(|t| &t.ssh)
}

struct Wire(CarriedLine);

impl Line for Wire {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout);
        Ok(())
    }
    fn close(&self) {
        self.0.close();
    }
}

/// The way to ssh. When ssh is gone, a write isn't what tells it: the read that follows says why it ended, a write could
/// only say "broken pipe" (BUG-266).
struct ToSsh<W>(W);

impl<W: io::Write> io::Write for ToSsh<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self.0.write(data) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(data.len()),
            r => r,
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self.0.flush() {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            r => r,
        }
    }
}

impl myxterm_rlogin::Line for Wire {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        Line::set_read_timeout(self, timeout)
    }
    fn close(&self) {
        self.0.close();
    }
}

/// Starts ssh and speaks Telnet through it. Blocks for the sign-in: on the session's own thread only.
pub fn connect(via: &Through, cfg: &Config) -> io::Result<myxterm_telnet::Connection> {
    start(carried(via, &cfg.host, cfg.port)?, cfg, FIRST_BYTES)
}

/// The same way for rlogin and rsh (PROTO-101).
pub fn for_rlogin(via: &Through, host: &str, port: u16) -> io::Result<myxterm_rlogin::Transport> {
    let c = carried(via, host, port)?;
    Ok(myxterm_rlogin::Transport {
        reader: Box::new(c.reader),
        writer: Box::new(ToSsh(c.writer)),
        line: Box::new(Wire(c.line)),
    })
}

fn carried(via: &Through, host: &str, port: u16) -> io::Result<Carried> {
    let names = (via.name.clone(), format!("{host}:{port}"));
    let said = Box::new(move |f: &Failure| said(f, &names.0, &names.1));
    if let Some(way) = &via.inside {
        return carry(crate::ssh_inside::open(way, host, port)?, said);
    }
    let program = stdio::stdio_program().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("this needs the system's OpenSSH client, which is not installed"),
        )
    })?;
    let bad = |e: myxterm_tunnels::ValidationError| {
        io::Error::new(io::ErrorKind::InvalidInput, e.to_string())
    };
    let known = stdio::known_hosts_option().map_err(bad)?;
    let args = stdio::stdio_args(&via.ssh, host, port, known.as_deref()).map_err(bad)?;
    carry(stdio::spawn_stdio(&program, &args)?, said)
}

fn start(
    carried: Carried,
    cfg: &Config,
    first: Duration,
) -> io::Result<myxterm_telnet::Connection> {
    let Carried {
        reader,
        writer,
        line,
    } = carried;
    let transport = Transport {
        reader: Box::new(reader),
        writer: Box::new(ToSsh(writer)),
        line: Box::new(Wire(line.clone())),
    };
    // The opening offers wait in the pipe until ssh is through; most servers answer them.
    let mut c = myxterm_telnet::over(transport, cfg)?;
    if line.wait_first(first) == Some(First::End) {
        // The read says why; a plain end is the device's.
        let n = c.reader.read(&mut [0; 1])?;
        debug_assert_eq!(n, 0);
    }
    Ok(c)
}

/// ssh's end in words. ssh's own lines come from the network: only the last one, escaped and short.
fn said(f: &Failure, via: &str, target: &str) -> String {
    match f {
        Failure::Never { why, status, lines } => match why {
            SshFailure::HostKeyUnknown => tr!(
                "the host key of \"{via}\" isn't saved yet. Open that SSH session once and check it, then connect again here",
                via = via
            ),
            SshFailure::HostKeyChanged => tr!(
                safety,
                "\"{via}\" showed a different host key than the saved one. This can mean an attack. Nothing was sent to {target}",
                via = via,
                target = target
            ),
            SshFailure::AuthFailed => tr!(
                "\"{via}\" accepted none of your SSH keys. This way signs in only with a key from the SSH agent or the session's key file, never with a password",
                via = via
            ),
            SshFailure::ForwardClosed => tr!(
                "\"{via}\" is connected, but it can't reach {target} or doesn't allow forwarding to it",
                via = via,
                target = target
            ),
            SshFailure::Unreachable(u) => match u {
                Unreachable::NotFound => {
                    tr!("the address of \"{via}\" could not be found", via = via)
                }
                Unreachable::Refused => tr!("\"{via}\" refused the connection", via = via),
                Unreachable::TimedOut => tr!("\"{via}\" did not answer", via = via),
                Unreachable::NoRoute | Unreachable::NoReason => {
                    tr!("\"{via}\" can't be reached", via = via)
                }
            },
            // Status 0 without a byte: the device closed the connection at once.
            SshFailure::Other if *status == Some(0) => {
                tr!("{target} closed the connection at once", target = target)
            }
            SshFailure::RefusedOptions | SshFailure::Other => {
                let last = lines.last().map(String::as_str).unwrap_or_default();
                let last: String = last.escape_debug().take(160).collect();
                tr!(
                    "ssh to \"{via}\" ended without a connection: {why}",
                    via = via,
                    why = last
                )
            }
        },
        Failure::Lost(Lost::StoppedAnswering) => {
            tr!("\"{via}\" stopped answering", via = via)
        }
        Failure::Lost(Lost::ClosedByServer | Lost::Lost) => {
            tr!("the SSH connection to \"{via}\" was lost", via = via)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, kind: Kind, host: &str) -> Entry {
        Entry {
            id: id.into(),
            name: format!("name of {id}"),
            kind,
            host: host.into(),
            ..Entry::default()
        }
    }

    #[test]
    fn a_session_with_a_jump_session_never_falls_back_to_a_direct_connection() {
        let mut e = session("sw", Kind::Telnet, "192.0.2.7");
        assert_eq!(of(&e, &[]), Ok(None));
        e.desktop.tunnel_via = Some("gate".into());
        assert!(of(&e, &[]).is_err(), "gone");
        assert!(of(&e, &[session("gate", Kind::Telnet, "192.0.2.1")]).is_err());
        let gate = session("gate", Kind::Ssh, "192.0.2.1");
        let t = of(&e, std::slice::from_ref(&gate))
            .expect("ok")
            .expect("via");
        assert_eq!(
            (t.name.as_str(), t.ssh.destination.as_str()),
            ("name of gate", "192.0.2.1")
        );
        let mut asks = gate.clone();
        asks.ssh.ask_sign_in = true;
        assert!(of(&e, &[asks]).is_err());
        // REG-294, review R3 G1: of a team, and nobody has opened it here.
        let mut new = gate.clone();
        new.team = Some(myxterm_sessions::TeamMark {
            ask: myxterm_sessions::Ask::New,
            ..Default::default()
        });
        assert!(of(&e, &[new]).unwrap_err().contains("name of gate"));
        let mut proxied = gate;
        proxied.ssh.proxy_command = vec!["nc".into()];
        assert!(of(&e, &[proxied]).is_err());
    }

    #[test]
    fn a_renamed_jump_session_is_the_same_way_a_moved_one_is_not() {
        let mut e = session("sw", Kind::Telnet, "192.0.2.7");
        e.desktop.tunnel_via = Some("gate".into());
        let way = |v: Entry| of(&e, &[v]).expect("ok");
        let gate = session("gate", Kind::Ssh, "192.0.2.1");
        let renamed = Entry {
            name: "other".into(),
            ..gate.clone()
        };
        let a = way(gate);
        assert!(same(&a, &way(renamed)));
        assert!(!same(&a, &way(session("gate", Kind::Ssh, "192.0.2.2"))));
        assert!(!same(&a, &None));
        // Two saved sessions with the same name and the same server are two ways.
        let mut second = session("gate", Kind::Ssh, "192.0.2.1");
        second.id = "gate2".into();
        let mut e2 = e.clone();
        e2.desktop.tunnel_via = Some("gate2".into());
        assert_ne!(a, of(&e2, &[second]).expect("ok"));
        assert_eq!(a.expect("a way").shown(), "name of gate (192.0.2.1)");
        let named = way(Entry {
            name: "gate 192.0.2.1".into(),
            ..session("gate", Kind::Ssh, "192.0.2.1")
        });
        assert_eq!(named.expect("a way").shown(), "gate 192.0.2.1");
    }

    /// By hand: `MYXTERM_TEST_VIA=user@server MYXTERM_TEST_TARGET=host:port`; the target speaks first (an SSH port does).
    #[test]
    #[ignore = "needs a real SSH server with a key"]
    fn through_a_real_ssh_server() {
        let (Ok(ssh), Ok(target)) = (
            std::env::var("MYXTERM_TEST_VIA"),
            std::env::var("MYXTERM_TEST_TARGET"),
        ) else {
            return;
        };
        let (host, port) = target.rsplit_once(':').expect("host:port");
        let mut via = Through {
            id: "s-1".into(),
            name: "gate".into(),
            ssh: SshVia {
                destination: ssh,
                ..SshVia::default()
            },
            inside: None,
        };
        let cfg = Config::new(host, port.parse().expect("port"));
        let mut c = connect(&via, &cfg).expect("connected");
        let mut b = [0u8; 256];
        let n = c.reader.read(&mut b).expect("bytes");
        println!("{:?}", String::from_utf8_lossy(&b[..n]));
        assert!(n > 0);
        c.control.close();
        // A closed port behind the server, and a server nobody knows.
        let shut = Config::new(host, 1);
        println!("{}", connect(&via, &shut).err().expect("closed port"));
        via.ssh.destination = "nobody@127.0.0.1:1".into();
        println!("{}", connect(&via, &shut).err().expect("no server"));
    }

    #[test]
    fn network_text_in_a_reason_is_short_and_escaped() {
        let f = Failure::Never {
            why: SshFailure::Other,
            status: Some(255),
            lines: vec![format!("evil \u{1b}[2J{}", "x".repeat(400))],
        };
        let t = said(&f, "gate", "192.0.2.7:23");
        assert!(!t.contains('\u{1b}') && t.chars().count() < 240, "{t}");
    }

    /// A shell stands in for ssh and the device behind it.
    #[cfg(unix)]
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a shell stands in for ssh, and this edition starts neither; its own way is tested in crates/sshterm/tests/inside.rs"
    )]
    fn telnet_runs_over_the_carried_stream() {
        use std::io::Write;
        let sh = |script: &str| {
            let args = ["-c".to_string(), script.to_string()];
            let child = stdio::spawn_stdio(std::path::Path::new("/bin/sh"), &args).expect("sh");
            carry(child, Box::new(|f| said(f, "gate", "192.0.2.7:23"))).expect("carry")
        };
        let cfg = Config::new("192.0.2.7", 23);
        let wait = Duration::from_secs(10);
        // IAC WILL ECHO, then text: the protocol bytes are not shown.
        let c = sh("printf '\\377\\373\\001login: '; read u; exit 0");
        let mut c = start(c, &cfg, wait).expect("open");
        let mut b = [0u8; 64];
        let n = c.reader.read(&mut b).expect("read");
        assert_eq!(&b[..n], b"login: ");
        assert!(c.control.remote_echo() && c.peer.is_none());
        c.writer.write_all(b"admin\n").expect("write");
        assert_eq!(c.reader.read(&mut b).expect("end"), 0);

        let c = sh("echo 'Host key verification failed.' >&2; exit 255");
        let e = start(c, &cfg, wait).err().expect("refused").to_string();
        assert!(e.contains("Open that SSH session once"), "{e}");
        // The same when ssh was gone before the opening offers were written.
        let c = sh("echo 'Host key verification failed.' >&2; exit 255");
        std::thread::sleep(Duration::from_millis(300));
        let e = start(c, &cfg, wait).err().expect("refused").to_string();
        assert!(e.contains("Open that SSH session once"), "{e}");
        // Quiet until a key is pressed: open after the wait.
        let c = sh("sleep 30");
        let c = start(c, &cfg, Duration::from_millis(50)).expect("quiet");
        c.control.close();
    }
}
