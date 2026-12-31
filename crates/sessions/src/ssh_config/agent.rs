//! `IdentityAgent` of `~/.ssh/config` for one host (issue #521): password managers such as Bitwarden and 1Password tell
//! their users to put their agent there, and a program started from the Dock never sees the shell's `SSH_AUTH_SOCK`.
//! The built-in SSH engine takes this one value from the file and nothing else.

use super::{Block, Directive, Import, applies, collect, expand_host_name};
use std::path::{Path, PathBuf};

/// The host a connection goes to, for `Host` patterns and `%` tokens.
#[derive(Debug, Clone, Copy, Default)]
pub struct Who<'a> {
    /// The name as the user knows it: the `Host` name for an entry from the file, else the address.
    pub alias: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub local_user: &'a str,
}

/// Which agent the file names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityAgent {
    /// `SSH_AUTH_SOCK`: the usual one.
    Usual,
    /// `none`, or a variable that isn't set: no agent is asked.
    Off,
    /// The socket (or, on Windows, the pipe) to use.
    At(PathBuf),
}

/// `Ok(None)`: the file says nothing for this host. `Err`: it does, but what can't be known here (a `Match` MyXterm
/// can't evaluate, a token it doesn't fill in).
pub fn identity_agent(
    text: &str,
    home: &Path,
    who: &Who<'_>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<IdentityAgent>, String> {
    let mut blocks = Vec::new();
    collect(text, home, 0, &[], &mut Import::default(), &mut blocks);
    let Some((value, host)) = first(&blocks, who.alias)? else {
        return Ok(None);
    };
    if value == "none" {
        return Ok(Some(IdentityAgent::Off));
    }
    if value == "SSH_AUTH_SOCK" {
        return Ok(Some(IdentityAgent::Usual));
    }
    let path = match value.strip_prefix('$').filter(|n| is_name(n)) {
        Some(name) => match env(name).filter(|v| !v.is_empty()) {
            Some(v) => v,
            None => return Ok(Some(IdentityAgent::Off)),
        },
        None => expand(&value, home, who, &host, env)?,
    };
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err("IdentityAgent isn't a full path".into());
    }
    Ok(Some(IdentityAgent::At(path)))
}

/// The first `IdentityAgent` that applies to `alias`, and the host name so far.
fn first(blocks: &[Block], alias: &str) -> Result<Option<(String, String)>, String> {
    let mut host: Option<String> = None;
    for b in blocks {
        let so_far = host.clone().unwrap_or_else(|| alias.to_string());
        let names_agent = |d: &Directive| matches!(d, Directive::IdentityAgent(_));
        match applies(&b.conds, alias, &so_far) {
            Ok(false) => continue,
            Err(criterion) if b.directives.iter().any(names_agent) => {
                return Err(format!(
                    "a `Match {criterion}` block, which MyXterm can't evaluate, sets IdentityAgent"
                ));
            }
            Err(_) => continue,
            Ok(true) => {}
        }
        for d in &b.directives {
            match d {
                Directive::HostName(v) if host.is_none() => {
                    host = Some(expand_host_name(v, alias)?)
                }
                Directive::IdentityAgent(v) => {
                    return Ok(Some((v.clone(), host.unwrap_or_else(|| alias.to_string()))));
                }
                _ => {}
            }
        }
    }
    Ok(None)
}

fn is_name(n: &str) -> bool {
    !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `~/`, `${NAME}` and the `%` tokens that say who and where; what else ssh would fill in is refused.
fn expand(
    value: &str,
    home: &Path,
    who: &Who<'_>,
    host: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let home = home.to_string_lossy();
    let mut out = String::new();
    let mut rest = value;
    if let Some(r) = value.strip_prefix('~') {
        if !r.starts_with(['/', '\\']) {
            return Err("IdentityAgent names another user's home".into());
        }
        out.push_str(&home);
        rest = r;
    }
    while let Some(i) = rest.find(['%', '$']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if let Some((name, after)) = tail.strip_prefix("${").and_then(|t| t.split_once('}')) {
            let v = env(name)
                .ok_or_else(|| format!("IdentityAgent uses ${{{name}}}, which isn't set"))?;
            out.push_str(&v);
            rest = after;
            continue;
        }
        if let Some(after) = tail.strip_prefix('$') {
            out.push('$');
            rest = after;
            continue;
        }
        let mut c = tail[1..].chars();
        match c.next() {
            Some('%') => out.push('%'),
            Some('d') => out.push_str(&home),
            Some('h') => out.push_str(host),
            Some('n') => out.push_str(who.alias),
            Some('p') => out.push_str(&who.port.to_string()),
            Some('r') => out.push_str(who.user),
            Some('u') => out.push_str(who.local_user),
            other => {
                return Err(format!(
                    "IdentityAgent uses %{}, which MyXterm doesn't fill in",
                    other.map(String::from).unwrap_or_default()
                ));
            }
        }
        rest = c.as_str();
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(cfg: &str, alias: &str) -> Result<Option<IdentityAgent>, String> {
        let who = Who {
            alias,
            port: 2222,
            user: "ops",
            local_user: "me",
        };
        let env = |n: &str| (n == "MY_AGENT").then(|| "/run/agent.sock".to_string());
        identity_agent(cfg, Path::new("/home/me"), &who, &env)
    }

    fn at(p: &str) -> Result<Option<IdentityAgent>, String> {
        Ok(Some(IdentityAgent::At(p.into())))
    }

    #[cfg(unix)]
    #[test]
    fn the_agent_of_a_password_manager_is_found() {
        // As Bitwarden and 1Password tell their users to write it.
        let bitwarden = "Host *\n  IdentityAgent /Users/me/.bitwarden-ssh-agent.sock\n";
        assert_eq!(
            ask(bitwarden, "web1"),
            at("/Users/me/.bitwarden-ssh-agent.sock")
        );
        let one = "Host *\n\tIdentityAgent \"~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock\"\n";
        assert_eq!(
            ask(one, "web1"),
            at("/home/me/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock")
        );
        assert_eq!(ask("Host *\n User x\n", "web1"), Ok(None));
        assert_eq!(ask("", "web1"), Ok(None));
    }

    #[cfg(unix)]
    #[test]
    fn the_first_value_that_applies_to_the_host_wins() {
        let cfg = "Host web* !web9\n IdentityAgent /a\nHost db\n HostName db.lab\n IdentityAgent none\n\
                   Host own\n IdentityAgent SSH_AUTH_SOCK\nHost *\n IdentityAgent /rest\n IdentityAgent /never\n";
        assert_eq!(ask(cfg, "web1"), at("/a"));
        assert_eq!(ask(cfg, "web9"), at("/rest"));
        assert_eq!(ask(cfg, "db"), Ok(Some(IdentityAgent::Off)));
        assert_eq!(ask(cfg, "own"), Ok(Some(IdentityAgent::Usual)));
        // For every host: a name that only `*` matches.
        assert_eq!(ask(cfg, ""), at("/rest"));
        let by_host = "Host db\n HostName db.lab\nMatch host db.lab\n IdentityAgent /m\n";
        assert_eq!(ask(by_host, "db"), at("/m"));
        assert_eq!(ask(by_host, "web"), Ok(None));
    }

    #[cfg(unix)]
    #[test]
    fn variables_and_tokens() {
        assert_eq!(ask("IdentityAgent $MY_AGENT\n", "h"), at("/run/agent.sock"));
        assert_eq!(
            ask("IdentityAgent $NOT_SET\n", "h"),
            Ok(Some(IdentityAgent::Off))
        );
        assert_eq!(
            ask("IdentityAgent ${MY_AGENT}.2\n", "h"),
            at("/run/agent.sock.2")
        );
        assert_eq!(
            ask(
                "Host h\n HostName h.lab\n IdentityAgent %d/%u/%r@%h-%n:%p%%\n",
                "h"
            ),
            at("/home/me/me/ops@h.lab-h:2222%")
        );
        for odd in ["${NOT_SET}/a", "%C", "/x/%", "agent.sock", "~root/a"] {
            assert!(
                ask(&format!("IdentityAgent {odd}\n"), "h").is_err(),
                "{odd}"
            );
        }
    }

    #[test]
    fn a_match_block_that_cant_be_judged_isnt_guessed() {
        let cfg = "Match exec \"test -e /x\"\n IdentityAgent /a\nHost *\n IdentityAgent /b\n";
        assert!(ask(cfg, "h").is_err());
        assert_eq!(
            ask(
                "Match exec \"x\"\n User y\nHost *\n IdentityAgent none\n",
                "h"
            ),
            Ok(Some(IdentityAgent::Off))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_pipe_is_a_full_path() {
        for p in [r"\\.\pipe\openssh-ssh-agent", "//./pipe/openssh-ssh-agent"] {
            assert_eq!(ask(&format!("IdentityAgent {p}\n"), "h"), at(p));
        }
    }
}
