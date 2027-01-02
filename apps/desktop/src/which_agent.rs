//! Which SSH agent the built-in engine asks (issue #521): the one `~/.ssh/config` names for the host with
//! `IdentityAgent`, as OpenSSH does, else the usual one of this computer. Only a path is read here, never a key.

use myxterm_sessions::ssh_config::{IdentityAgent, Who};
use myxterm_ssh::AgentSource;

/// For a connection to `who`.
pub(crate) fn of(who: &Who<'_>) -> AgentSource {
    // Tests must not depend on whose computer they run on.
    if cfg!(test) {
        return AgentSource::Env;
    }
    let config = myxterm_paths::home_dir()
        .and_then(|h| Some((std::fs::read_to_string(h.join(".ssh/config")).ok()?, h)));
    config.map_or(AgentSource::Env, |(text, home)| {
        from_config(&text, &home, who)
    })
}

/// For what isn't about one host: the key manager and a run on several hosts. What the file says for every host counts.
pub(crate) fn usual() -> AgentSource {
    of(&Who::default())
}

fn from_config(text: &str, home: &std::path::Path, who: &Who<'_>) -> AgentSource {
    let env = |n: &str| std::env::var(n).ok();
    match myxterm_sessions::ssh_config::identity_agent(text, home, who, &env) {
        Ok(Some(IdentityAgent::At(p))) => AgentSource::Path(p),
        Ok(Some(IdentityAgent::Off)) => AgentSource::Disabled,
        // What can't be known here is not guessed: the usual agent, as without the line.
        Ok(None | Some(IdentityAgent::Usual)) | Err(_) => AgentSource::Env,
    }
}

/// Whether something is there to ask, without asking it.
pub(crate) fn is_there(agent: &AgentSource) -> bool {
    match agent {
        AgentSource::Disabled => false,
        AgentSource::Path(p) => p.exists(),
        #[cfg(unix)]
        AgentSource::Env => std::env::var_os("SSH_AUTH_SOCK").is_some_and(|s| !s.is_empty()),
        #[cfg(windows)]
        AgentSource::Env => std::path::Path::new(r"\\.\pipe\openssh-ssh-agent").exists(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_names_the_agent_and_none_means_none() {
        // An absolute path on every system; nothing is written there.
        let home = std::env::temp_dir();
        let who = Who {
            alias: "web1",
            ..Who::default()
        };
        let ask = |t: &str| from_config(t, &home, &who);
        assert_eq!(
            ask("Host *\n IdentityAgent ~/.bitwarden-ssh-agent.sock\n"),
            AgentSource::Path(home.join(".bitwarden-ssh-agent.sock"))
        );
        assert_eq!(
            ask("Host web1\n IdentityAgent none\n"),
            AgentSource::Disabled
        );
        assert_eq!(ask("Host web2\n IdentityAgent none\n"), AgentSource::Env);
        assert_eq!(ask("IdentityAgent %C\n"), AgentSource::Env);
        assert!(!is_there(&AgentSource::Disabled));
        assert!(!is_there(&AgentSource::Path(home.join("no-such-agent"))));
        assert!(is_there(&AgentSource::Path(home)));
    }
}
