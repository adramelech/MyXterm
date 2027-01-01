//! What ssh would really do with a command line, together with this person's own ssh config (TEAM-001, review R2 N1).
//!
//! A session that a team shares leads to a host somebody else has chosen. A `Host *` block in the person's config may
//! open ports, forward the agent or X11, or hand over a Kerberos ticket on every host. Most of it is switched off by name
//! on the command line, but `ClearAllForwardings` would clear the session's own forwards as well, so with some the
//! config's come along. Nothing here reads the config: `ssh -G` with the final arguments says what comes out, and what the
//! person has not asked for refuses the connection.

use myxterm_spawn_lock::SpawnAlone as _;
use std::ffi::OsStr;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long both questions to ssh together may take (a `Match exec` of the config runs in between).
pub const LIMIT: Duration = Duration::from_secs(5);
/// `ssh -G` prints far less, and a pipe holds as much without anybody reading.
const MAX_ANSWER: usize = 60 << 10;
/// Of a config line, in a message.
const MAX_SHOWN: usize = 120;

/// What the person has switched on for this connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowed {
    pub agent: bool,
    pub x11: bool,
    /// The connection's own `-L`, `-R` and `-D` with their values, as they stand in the arguments.
    pub forwards: Vec<String>,
}

/// Why the connection is not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The config adds this line to the host, written as in a config (`RemoteForward 2222 [localhost]:22`).
    Adds(String),
    /// ssh didn't say, and the connection has forwards of its own that the config's could join.
    NotAsked,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Adds(line) => write!(
                f,
                "your ssh config adds {line} to this host, which your team has chosen: change the config, or use the \
                 built-in engine"
            ),
            Refused::NotAsked => f.write_str(
                "ssh didn't say what your ssh config adds to this host, which your team has chosen: try again, or use the \
                 built-in engine",
            ),
        }
    }
}

/// An ssh built without Kerberos says that it doesn't know `GSSAPIDelegateCredentials` and goes on: there is no ticket it
/// could hand over, and nothing went wrong.
pub(crate) fn no_kerberos(line: &str) -> bool {
    line.to_ascii_lowercase()
        .contains("unsupported option \"gssapidelegatecredentials\"")
}

/// The standard output of `program args`; `None` when it failed, printed too much or took longer than `until`. Runs a
/// process and waits: never on the interface's thread.
pub fn answer<A: AsRef<OsStr>>(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = A>,
    env: &[(String, String)],
    until: Instant,
) -> Option<String> {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let mut child = cmd
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env_remove("BW_SESSION")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn_alone()
        .ok()?;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                let out = child.wait_with_output().ok()?.stdout;
                return (s.success() && out.len() <= MAX_ANSWER)
                    .then(|| String::from_utf8_lossy(&out).into_owned());
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Where ssh goes for a destination, with this person's config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub user: String,
    pub host: String,
    pub port: u16,
    /// `ProxyJump` of the config.
    pub jump: Option<String>,
    /// `ProxyCommand` of the config.
    pub command: Option<String>,
}

/// Asks ssh where it goes for `host`, told only what the session itself says. `None`: it didn't answer until `until`. Runs a
/// process: never on the interface's thread.
pub fn route(
    program: impl AsRef<OsStr>,
    user: Option<&str>,
    host: &str,
    port: Option<u16>,
    until: Instant,
) -> Option<Route> {
    let mut args = vec!["-G".to_owned()];
    if let Some(p) = port {
        args.extend(["-p".to_owned(), p.to_string()]);
    }
    if let Some(u) = user {
        args.extend(["-l".to_owned(), u.to_owned()]);
    }
    args.extend(["--".to_owned(), host.to_owned()]);
    parse_route(&answer(program, args, &[], until)?)
}

fn parse_route(got: &str) -> Option<Route> {
    let value = |key: &str| {
        got.lines().find_map(|l| {
            let (k, v) = l.trim_end().split_once(' ')?;
            k.eq_ignore_ascii_case(key).then(|| v.trim().to_owned())
        })
    };
    let some = |v: String| (!v.is_empty() && !v.eq_ignore_ascii_case("none")).then_some(v);
    Some(Route {
        user: value("user")?,
        host: value("hostname")?,
        port: value("port")?.parse().ok()?,
        jump: value("proxyjump").and_then(some),
        command: value("proxycommand").and_then(some),
    })
}

/// Asks ssh about the final arguments `args` of a connection to a host that a team has chosen. `Ok`: nothing comes out
/// that the person has not asked for. Runs processes: never on the interface's thread.
pub fn check(
    program: impl AsRef<OsStr>,
    args: &[String],
    env: &[(String, String)],
    allowed: &Allowed,
) -> Result<(), Refused> {
    let until = Instant::now() + LIMIT;
    let program = program.as_ref();
    let dump = |args: &[String]| {
        let all = std::iter::once("-G").chain(args.iter().map(String::as_str));
        answer(program, all, env, until)
    };
    let Some(got) = dump(args) else {
        // Without forwards of its own every option that matters is fixed on the command line.
        return if allowed.forwards.is_empty() {
            Ok(())
        } else {
            Err(Refused::NotAsked)
        };
    };
    // How this ssh writes the connection's own forwards: it says so itself, without any config.
    let own = if allowed.forwards.is_empty() {
        String::new()
    } else {
        let mut bare = vec!["-F".to_owned(), "none".to_owned()];
        bare.extend(allowed.forwards.iter().cloned());
        bare.extend(["--".to_owned(), "localhost".to_owned()]);
        dump(&bare).ok_or(Refused::NotAsked)?
    };
    match added(&got, &own, allowed) {
        Some(line) => Err(Refused::Adds(line)),
        None => Ok(()),
    }
}

/// The first line of `got` that nobody here has asked for, as a config would write it.
fn added(got: &str, own: &str, allowed: &Allowed) -> Option<String> {
    got.lines().find_map(|line| {
        let (key, value) = line.trim_end().split_once(' ')?;
        let name = match key.to_ascii_lowercase().as_str() {
            "localforward" => "LocalForward",
            "remoteforward" => "RemoteForward",
            "dynamicforward" => "DynamicForward",
            "forwardagent" if !allowed.agent && value != "no" => "ForwardAgent",
            "forwardx11" if !allowed.x11 && value != "no" => "ForwardX11",
            "gssapidelegatecredentials" if value != "no" => "GSSAPIDelegateCredentials",
            "tunnel" if !matches!(value, "no" | "false") => "Tunnel",
            _ => return None,
        };
        let forward = name.ends_with("Forward");
        if forward
            && own
                .lines()
                .any(|o| o.trim_end().eq_ignore_ascii_case(line.trim_end()))
        {
            return None;
        }
        let shown: String = value
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_SHOWN)
            .collect();
        Some(format!("{name} {shown}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = "user me\nlocalforward [127.0.0.1]:81 [h]:80\n";

    fn all() -> Allowed {
        Allowed {
            forwards: vec!["-L".into(), "127.0.0.1:81:h:80".into()],
            ..Allowed::default()
        }
    }

    /// REG-296: every line that would reach the team's host is refused by name; the connection's own are not.
    #[test]
    fn a_line_nobody_asked_for_is_named() {
        let clean = "user me\nforwardagent no\nforwardx11 no\ngssapidelegatecredentials no\ntunnel false\n\
                     tunneldevice any:any\nforwardx11trusted yes\n";
        assert_eq!(added(clean, OWN, &all()), None);
        assert_eq!(added(&format!("{clean}{OWN}"), OWN, &all()), None);
        for (line, said) in [
            (
                "remoteforward 2222 [localhost]:22",
                "RemoteForward 2222 [localhost]:22",
            ),
            (
                "localforward 8080 [localhost]:80",
                "LocalForward 8080 [localhost]:80",
            ),
            ("dynamicforward 1080", "DynamicForward 1080"),
            ("forwardagent yes", "ForwardAgent yes"),
            (
                "forwardagent /tmp/agent.sock",
                "ForwardAgent /tmp/agent.sock",
            ),
            ("forwardx11 yes", "ForwardX11 yes"),
            (
                "gssapidelegatecredentials yes",
                "GSSAPIDelegateCredentials yes",
            ),
            ("tunnel point-to-point", "Tunnel point-to-point"),
        ] {
            let got = format!("user me\n{OWN}{line}\n");
            assert_eq!(added(&got, OWN, &all()).as_deref(), Some(said));
        }
        // Ticked by the person in this session.
        let ticked = Allowed {
            agent: true,
            x11: true,
            ..all()
        };
        assert_eq!(
            added("forwardagent yes\nforwardx11 yes\n", OWN, &ticked),
            None
        );
    }

    #[test]
    fn a_route_is_read_from_what_ssh_says() {
        let said = "user ops\nhostname 10.8.0.5\nport 2222\nproxyusefdpass no\nproxyjump bastion\n";
        let r = parse_route(said).expect("a route");
        assert_eq!(
            (r.user.as_str(), r.host.as_str(), r.port),
            ("ops", "10.8.0.5", 2222)
        );
        assert_eq!((r.jump.as_deref(), r.command), (Some("bastion"), None));
        let none = "user me\r\nhostname gate\r\nport 22\r\nproxycommand none\r\n";
        let r = parse_route(none).expect("a route");
        assert_eq!((r.host.as_str(), r.jump, r.command), ("gate", None, None));
        for half in ["", "user me\nport 22\n", "user me\nhostname gate\nport x\n"] {
            assert_eq!(parse_route(half), None);
        }
    }

    #[test]
    fn nothing_of_a_config_draws_on_the_screen() {
        let got = "remoteforward 2222 \x1b[31mx\u{7}\n";
        let said = added(got, "", &Allowed::default()).unwrap();
        assert!(!said.chars().any(char::is_control), "{said:?}");
        let long = format!("tunnel {}\n", "x".repeat(5000));
        assert!(added(&long, "", &Allowed::default()).unwrap().len() < 200);
    }

    /// REG-296: an ssh that says nothing refuses only where the config could add something.
    #[test]
    fn no_answer_refuses_a_connection_with_forwards() {
        let args = ["--".to_owned(), "db1".to_owned()];
        let none = "/nonexistent/myxterm-no-ssh";
        assert_eq!(check(none, &args, &[], &all()), Err(Refused::NotAsked));
        assert_eq!(check(none, &args, &[], &Allowed::default()), Ok(()));
        let said = Refused::NotAsked.to_string();
        assert!(said.contains("built-in engine"), "{said}");
    }

    #[cfg(unix)]
    mod with_ssh {
        use super::*;

        const SSH: &str = "/usr/bin/ssh";

        /// `config` for one test, and `-F` with it in front of the arguments.
        fn asked(
            name: &str,
            config: &str,
            args: &[&str],
            allowed: &Allowed,
        ) -> Option<Result<(), Refused>> {
            if !std::path::Path::new(SSH).exists() {
                return None;
            }
            let dir =
                std::env::temp_dir().join(format!("myxterm-cc-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("config");
            std::fs::write(&file, config).unwrap();
            let mut all = vec!["-F".to_owned(), file.to_string_lossy().into_owned()];
            all.extend(args.iter().map(|a| (*a).to_owned()));
            let r = check(SSH, &all, &[], allowed);
            let _ = std::fs::remove_dir_all(&dir);
            Some(r)
        }

        /// REG-296, review R2 N1: a forward of the session's own must not bring the config's along.
        #[test]
        fn the_configs_forwards_are_refused_and_the_own_ones_go() {
            let own = [
                "-L",
                "127.0.0.1:81:h:80",
                "-R",
                "[::1]:9001:z:1",
                "-D",
                "127.0.0.1:1081",
            ];
            let allowed = Allowed {
                forwards: own.iter().map(|s| (*s).to_owned()).collect(),
                ..Allowed::default()
            };
            let fixed = [
                "-o",
                "ForwardAgent=no",
                "-o",
                "ForwardX11=no",
                "-o",
                "GSSAPIDelegateCredentials=no",
            ];
            let mut args: Vec<&str> = fixed.to_vec();
            args.extend(["-o", "Tunnel=no"]);
            args.extend(own);
            args.extend(["--", "db1"]);
            let quiet = "Host *\n  ForwardAgent yes\n  ForwardX11 yes\n  Tunnel yes\n  GSSAPIDelegateCredentials yes\n";
            let Some(r) = asked("quiet", quiet, &args, &allowed) else {
                return;
            };
            assert_eq!(r, Ok(()));
            for line in [
                "RemoteForward 2222 localhost:22",
                "LocalForward 8080 localhost:80",
                "DynamicForward 1080",
            ] {
                let config = format!("Host *\n  {line}\n");
                let r = asked("adds", &config, &args, &allowed).unwrap();
                let Err(Refused::Adds(said)) = r else {
                    panic!("{line}: {r:?}")
                };
                assert_eq!(said.split(' ').next(), line.split(' ').next());
                // Another host's block says nothing about this one.
                let other = format!("Host db2\n  {line}\n");
                assert_eq!(asked("other", &other, &args, &allowed), Some(Ok(())));
            }
        }

        /// An ssh that doesn't say how it writes the own forwards: nothing tells them from the config's.
        #[test]
        fn half_an_answer_is_none() {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = std::env::temp_dir().join(format!("myxterm-cc-half-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let ssh = dir.join("ssh");
            let text = "#!/bin/sh\ncase \"$*\" in *'-F none'*) exit 1;; esac\necho 'remoteforward 2222 [localhost]:22'\n";
            std::fs::write(&ssh, text).unwrap();
            std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
            let args = ["--".to_owned(), "db1".to_owned()];
            let r = check(&ssh, &args, &[], &all());
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(r, Err(Refused::NotAsked));
        }

        /// Without forwards of its own the command line leaves the config nothing to add.
        #[test]
        fn cleared_forwardings_leave_nothing_to_refuse() {
            let config = "Host *\n  RemoteForward 2222 localhost:22\n  LocalForward 8080 localhost:80\n  DynamicForward 1080\n";
            let args = ["-o", "ClearAllForwardings=yes", "--", "db1"];
            let Some(r) = asked("clear", config, &args, &Allowed::default()) else {
                return;
            };
            assert_eq!(r, Ok(()));
            let r = asked("open", config, &["--", "db1"], &Allowed::default());
            assert!(matches!(r, Some(Err(Refused::Adds(_)))), "{r:?}");
        }

        /// A `Match exec` that hangs costs the time limit, not the connection's safety.
        #[test]
        fn an_answer_that_takes_too_long_is_none() {
            let until = Instant::now() + Duration::from_millis(200);
            let t = Instant::now();
            assert_eq!(answer("/bin/sleep", ["20"], &[], until), None);
            assert!(t.elapsed() < Duration::from_secs(5));
        }
    }
}
