//! What this person's ssh config makes of the names in a team's session (TEAM-001, review M5): `db1` may be another host here
//! than on the computer of whoever shared it. `ssh -G` says so without connecting; a second run without any config says what
//! the name means by itself.

use myxterm_l10n::tr;
use myxterm_sessions::{Engine, Entry, Kind};
use std::path::Path;
use std::time::{Duration, Instant};

/// For all names of one session together.
const LIMIT: Duration = Duration::from_secs(5);
/// Hosts on the way that are asked about.
const MAX_NAMES: usize = 6;

/// What the config says about one name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub host: String,
    pub port: String,
    pub user: String,
    /// `ProxyJump` or `ProxyCommand`.
    pub through: Option<String>,
    /// What else it does with this name that a person would want to know (review R2 S7): "RemoteCommand tmux".
    pub adds: Vec<String>,
}

fn parse(text: &str) -> Option<Resolved> {
    let mut r = Resolved::default();
    let mut local = (None, false);
    for (k, v) in text.lines().filter_map(|l| l.split_once(' ')) {
        match k {
            "stricthostkeychecking" if matches!(v, "no" | "off" | "false") => {
                r.adds.push("StrictHostKeyChecking no".to_owned());
            }
            "remotecommand" if v != "none" => r.adds.push(format!("RemoteCommand {v}")),
            "localcommand" if v != "none" => local.0 = Some(v),
            "permitlocalcommand" => local.1 = v == "yes",
            // The language is in the config of nearly every system.
            "sendenv" if !matches!(v.split('_').next(), Some("LANG" | "LC")) => {
                r.adds.push(format!("SendEnv {v}"));
            }
            "setenv" => r.adds.push(format!("SetEnv {v}")),
            "hostname" => v.clone_into(&mut r.host),
            "port" => v.clone_into(&mut r.port),
            "user" => v.clone_into(&mut r.user),
            "proxyjump" | "proxycommand" if v != "none" => r.through = Some(v.to_owned()),
            _ => {}
        }
    }
    if let (Some(v), true) = local {
        r.adds.push(format!("LocalCommand {v}"));
    }
    (!r.host.is_empty() && !r.port.is_empty()).then_some(r)
}

/// `None`: ssh didn't answer. `config`: `-F` with this file.
fn ask(ssh: &str, host: &str, config: Option<&str>, until: Instant) -> Option<Resolved> {
    let mut args = Vec::new();
    if let Some(f) = config {
        args.extend(["-F", f]);
    }
    args.extend(["-G", "--", host]);
    parse(&myxterm_tunnels::config_check::answer(
        ssh,
        args,
        &[],
        until,
    )?)
}

/// The host names a session connects to, in the order of the way, each once. None for the built-in engine: it reads no config.
fn names(e: &Entry) -> Vec<String> {
    let mut out = Vec::new();
    let reads = match e.kind {
        Kind::Ssh => e.ssh.engine() == Engine::System,
        // The built-in client reads no config.
        Kind::Mosh => crate::mosh_tab::client(e) == myxterm_sessions::MoshClient::System,
        Kind::Telnet
        | Kind::Rlogin
        | Kind::Rdp
        | Kind::Vnc
        | Kind::Web
        | Kind::Ftp
        | Kind::S3
        | Kind::Local
        | Kind::Serial => false,
    };
    if !reads {
        return out;
    }
    let hops = e.jump.as_deref().unwrap_or_default().split(',');
    let hops = hops.filter_map(|h| crate::connect::parse_destination(h.trim()).ok());
    for h in hops.map(|(_, h, _)| h).chain([e.host.clone()]) {
        // ssh refuses the others itself; nothing odd is handed to a `Match exec` of the config before the person says yes.
        if crate::connect::valid_host(&h) && !out.contains(&h) {
            out.push(h);
        }
    }
    out.truncate(MAX_NAMES);
    out
}

/// One name of a session that the config sends elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rewritten {
    pub name: String,
    pub to: Resolved,
    pub host: bool,
    pub port: bool,
}

/// When ssh couldn't be asked: nothing is changed where this person has no config at all, else nobody knows.
pub(crate) fn nothing() -> Option<Vec<Rewritten>> {
    let own = myxterm_paths::home_dir()?.join(".ssh").join("config");
    matches!(own.try_exists(), Ok(false)).then(Vec::new)
}

/// Which names of `e` the ssh config changes. `None`: ssh couldn't be asked. Runs processes: off the interface's thread.
pub(crate) fn rewritten(e: &Entry, config: Option<&str>) -> Option<Vec<Rewritten>> {
    rewritten_by(&crate::platform::ssh_program(), e, config)
}

fn rewritten_by(ssh: &str, e: &Entry, config: Option<&str>) -> Option<Vec<Rewritten>> {
    Some(asked_by(ssh, e, config)?.names)
}

/// What the question before a connection says about this computer's part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    pub names: Vec<Rewritten>,
    /// Name and option.
    pub adds: Vec<(String, String)>,
    /// Where the session itself leads in the end: what a host key would be kept under.
    pub end: Option<(String, u16)>,
}

/// `None`: ssh couldn't be asked. Runs processes: off the interface's thread.
pub(crate) fn asked(e: &Entry) -> Option<Asked> {
    asked_by(&crate::platform::ssh_program(), e, None)
}

/// Whether this computer has a host key for where `e` leads. `None`: it has none to have, or the file can't be read.
pub(crate) fn has_key(e: &Entry, asked: Option<&Asked>, file: Option<&Path>) -> Option<bool> {
    if !matches!(e.kind, Kind::Ssh | Kind::Mosh) {
        return None;
    }
    let own = || (e.host.trim().to_owned(), e.port.unwrap_or(22));
    let (host, port) = asked.and_then(|a| a.end.clone()).unwrap_or_else(own);
    let known = myxterm_ssh::KnownHosts::load(&[file?.to_owned()]).ok()?;
    Some(!known.known_algorithms(&host, port).is_empty())
}

fn asked_by(ssh: &str, e: &Entry, config: Option<&str>) -> Option<Asked> {
    let until = Instant::now() + LIMIT;
    let (mut out, mut adds, mut end) = (Vec::new(), Vec::new(), None);
    for name in names(e) {
        let with = ask(ssh, &name, config, until)?;
        let all = with.adds.iter().map(|a| (name.clone(), a.clone()));
        adds.extend(all);
        if name == e.host {
            let port = e.port.or_else(|| with.port.parse().ok());
            end = Some((with.host.clone(), port.unwrap_or(22)));
        }
        let bare = ask(ssh, &name, Some("none"), until)?;
        let host = !with.host.eq_ignore_ascii_case(&bare.host);
        // A port of the session's own is stronger than the config's.
        let own_port = name == e.host && e.port.is_some();
        let port = with.port != bare.port && !own_port;
        if host || port || with.through != bare.through {
            out.push(Rewritten {
                name,
                to: with,
                host,
                port,
            });
        }
    }
    Some(Asked {
        names: out,
        adds,
        end,
    })
}

/// "Your ssh config also sets for db1: RemoteCommand tmux." One line for each name.
pub(crate) fn adds_words(all: &[(String, String)]) -> Vec<String> {
    let plain = |s: &str| myxterm_sync::names::plain(s, 120);
    let mut by: Vec<(&str, Vec<String>)> = Vec::new();
    for (name, what) in all {
        match by.last_mut().filter(|(n, _)| n == name) {
            Some((_, v)) => v.push(plain(what)),
            None => by.push((name, vec![plain(what)])),
        }
    }
    (by.into_iter())
        .map(|(name, what)| {
            tr!(
                safety,
                "Your ssh config also sets for {name}: {options}.",
                name = plain(name),
                options = what.join("; ")
            )
        })
        .collect()
}

/// "Your ssh config sends db1 to 192.0.2.7." for the question.
pub(crate) fn words(r: &Rewritten) -> String {
    let plain = |s: &str| myxterm_sync::names::plain(s, 200);
    let to = match (r.host, r.port) {
        (_, true) => format!("{}:{}", plain(&r.to.host), plain(&r.to.port)),
        _ => plain(&r.to.host),
    };
    let name = plain(&r.name);
    match &r.to.through {
        Some(t) => tr!(
            safety,
            "Your ssh config changes {name}: it leads to {host}, through {way}.",
            name = name,
            host = to,
            way = plain(t)
        ),
        None => tr!(
            safety,
            "Your ssh config changes {name}: it leads to {host}.",
            name = name,
            host = to
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh() -> Option<&'static str> {
        std::path::Path::new("/usr/bin/ssh")
            .exists()
            .then_some("/usr/bin/ssh")
    }

    fn session(host: &str) -> Entry {
        Entry {
            name: "db".into(),
            host: host.into(),
            ssh: myxterm_sessions::SshOptions {
                engine: Some(Engine::System),
                ..Default::default()
            },
            ..Entry::default()
        }
    }

    /// REG-296: a name that this person's config knows is said before the first connection.
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "the system's ssh, which reads the config, is not started in this edition"
    )]
    fn a_name_the_config_knows_is_said() {
        let Some(ssh) = ssh() else { return };
        let dir = std::env::temp_dir().join(format!("myxterm-team-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        let text = "Host db1\n  HostName 192.0.2.7\n  Port 2222\nHost gate\n  ProxyJump other.example\nHost *\n  ForwardAgent yes\n";
        std::fs::write(&file, text).unwrap();
        let f = file.to_str();

        let r = rewritten_by(ssh, &session("db1"), f).unwrap();
        assert_eq!(r.len(), 1);
        assert!(r[0].host && r[0].port);
        assert_eq!(
            words(&r[0]),
            "Your ssh config changes db1: it leads to 192.0.2.7:2222."
        );
        // The session's own port wins over the config's.
        let own = Entry {
            port: Some(22),
            ..session("db1")
        };
        assert!(!rewritten_by(ssh, &own, f).unwrap()[0].port);
        // A jump host is looked at as well.
        let via = Entry {
            jump: Some("ops@gate:2200".into()),
            ..session("db2")
        };
        let r = rewritten_by(ssh, &via, f).unwrap();
        assert_eq!((r.len(), r[0].name.as_str()), (1, "gate"));
        assert!(words(&r[0]).contains("through other.example"), "{r:?}");
        assert_eq!(rewritten_by(ssh, &session("db2"), f), Some(Vec::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review R2 S7: what the config does with the host is said, and whether a key of it is known.
    #[test]
    fn what_the_config_adds_and_a_known_key_are_said() {
        let r = parse(
            "hostname 192.0.2.7\nport 22\nstricthostkeychecking false\nremotecommand tmux attach\n\
             localcommand touch x\npermitlocalcommand no\nsendenv LANG\nsendenv LC_*\nsendenv TOKEN\nsetenv A=b\n",
        )
        .unwrap();
        let said = [
            "StrictHostKeyChecking no",
            "RemoteCommand tmux attach",
            "SendEnv TOKEN",
            "SetEnv A=b",
        ];
        assert_eq!(r.adds, said);
        let r = parse(
            "hostname h\nport 22\nlocalcommand touch x\npermitlocalcommand yes\nstricthostkeychecking ask\n",
        );
        assert_eq!(r.unwrap().adds, ["LocalCommand touch x"]);
        let two = [
            ("db1".to_owned(), "A".to_owned()),
            ("db1".into(), "B".into()),
        ];
        assert_eq!(
            adds_words(&two),
            ["Your ssh config also sets for db1: A; B."]
        );

        let dir = std::env::temp_dir().join(format!("myxterm-team-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("known_hosts");
        let key =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g";
        std::fs::write(&file, format!("192.0.2.7 {key}\n[db1]:2222 {key}\n")).unwrap();
        let has = |e: &Entry, a: Option<&Asked>| has_key(e, a, Some(&file));
        assert_eq!(has(&session("db1"), None), Some(false));
        let other = Entry {
            port: Some(2222),
            ..session("db1")
        };
        assert_eq!(has(&other, None), Some(true));
        // Under the name the config makes of it.
        let to = Asked {
            end: Some(("192.0.2.7".into(), 22)),
            ..Asked::default()
        };
        assert_eq!(has(&session("db1"), Some(&to)), Some(true));
        let mut web = session("db1");
        web.kind = Kind::Web;
        assert_eq!(has(&web, None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_odd_is_handed_to_ssh() {
        for h in ["-oProxyCommand=x", "a$(id)", "a b", "", "a;b"] {
            assert_eq!(names(&session(h)), Vec::<String>::new(), "{h}");
        }
        let mut rdp = session("db1");
        rdp.kind = Kind::Rdp;
        assert!(names(&rdp).is_empty());
        // The built-in engine reads no config.
        let mut own = session("db1");
        own.ssh.engine = Some(Engine::Builtin);
        assert!(names(&own).is_empty());
        // The App Store edition has only that one, whatever the session says.
        assert_eq!(names(&session("db1")).is_empty(), crate::edition::STORE);
    }
}
