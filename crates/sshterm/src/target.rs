//! Where a built-in-engine tab connects: an explicit, validated description built by the app from a saved session.
//! Nothing here reads `~/.ssh/config` (ADR-0004: the system-ssh path keeps that).

use myxterm_ssh::{
    AgentSource, ConnectConfig, HopConfig, Keepalive, LegacyAlgorithms, Proxy, X11Mode,
};
use std::path::PathBuf;
use std::time::Duration;

/// One SSH server (a jump host or the target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Key files the session configured, tried after the agent; one that is missing or unreadable is reported.
    pub identity_files: Vec<PathBuf>,
    /// OpenSSH's default identities, tried after `identity_files`; missing ones are skipped silently.
    pub default_identity_files: Vec<PathBuf>,
    /// Certificate files the session chose. With one, `-cert.pub` files beside the keys aren't looked for.
    pub certificate_files: Vec<PathBuf>,
}

impl Hop {
    pub fn new(host: impl Into<String>, port: u16, user: impl Into<String>) -> Hop {
        Hop {
            host: host.into(),
            port,
            user: user.into(),
            identity_files: Vec::new(),
            default_identity_files: Vec::new(),
            certificate_files: Vec::new(),
        }
    }

    fn config(&self) -> HopConfig {
        let mut h = HopConfig::new(self.host.clone(), self.port, self.user.clone());
        h.identity_files = self.identity_files.clone();
        h.default_identity_files = self.default_identity_files.clone();
        h.certificate_files = self.certificate_files.clone();
        h
    }

    /// `user@host[:port]`.
    pub fn label(&self) -> String {
        if self.port == 22 {
            format!("{}@{}", self.user, self.host)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        }
    }
}

/// A built-in-engine connection: target, jump chain (nearest first) and the engine options a session can set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub hop: Hop,
    pub jumps: Vec<Hop>,
    /// known_hosts files consulted for every hop; the first one is where "Trust and save" appends.
    pub known_hosts: Vec<PathBuf>,
    pub agent: AgentSource,
    /// Keepalive interval; `None` = the engine default (30 s, 3 missed).
    pub keepalive: Option<Duration>,
    /// TCP connect / key exchange / authentication timeout; `None` = the engine default (15 s).
    pub timeout: Option<Duration>,
    /// `TERM` sent with the PTY request.
    pub term: String,
    /// Variables sent before the shell starts (SSH-103).
    pub env: Vec<(String, String)>,
    /// SOCKS5 / HTTP proxy or ProxyCommand in front of the first hop (SSH-010).
    pub proxy: Option<Proxy>,
    /// X11 forwarding for the shell (SSH-018); `None` = off.
    pub x11: Option<X11Mode>,
    /// With [`Self::x11`]: MyXterm's own X server instead of one found on this computer. No fallback either way.
    pub x11_own: Option<crate::own_x::OwnX>,
    /// Agent forwarding for this tab's shell (SSH-017); `None` = off. Never set for files, tunnels, runs and helpers.
    pub agent_forward: Option<crate::agent_use::AgentWish>,
    /// Runs instead of the login shell, on the PTY (the session's remote command, issue #292); `None` = the shell.
    pub command: Option<String>,
    /// The session's legacy algorithms (#346). Applied to the target hop only, never to a jump host.
    pub legacy: LegacyAlgorithms,
    /// Port forwards this tab runs over its connection (issue #335); empty for a tab that doesn't own them.
    pub forwards: Vec<crate::forwards::ForwardRule>,
    /// Nobody is at the pane: an automatic reconnect (issue #327, Fable M4/M5). Keys and the agent only; no card,
    /// no prompt and no stored secret: anything that would ask stops the attempt ([`crate::Request::NeedsUser`]).
    pub unattended: bool,
    /// Hosts of this chain whose changed key the user replaced on the card just before this connection: for this
    /// connection their key isn't "verified before", so no stored password goes to them and the session's remote
    /// command waits for an act in the pane (HOST_KEY_REPLACE_R1 M3).
    pub replaced: Vec<myxterm_ssh::ReplacedHost>,
}

impl Target {
    pub fn new(hop: Hop, known_hosts: Vec<PathBuf>) -> Target {
        Target {
            hop,
            jumps: Vec::new(),
            known_hosts,
            agent: AgentSource::Env,
            keepalive: None,
            timeout: None,
            term: "xterm-256color".into(),
            env: Vec::new(),
            proxy: None,
            x11: None,
            x11_own: None,
            agent_forward: None,
            command: None,
            legacy: LegacyAlgorithms::default(),
            forwards: Vec::new(),
            unattended: false,
            replaced: Vec::new(),
        }
    }

    /// `user@host[:port]` plus ` via a,b` for a jump chain.
    /// The target's own label in the chain, as the engine makes it.
    pub(crate) fn hop_label(&self) -> myxterm_ssh::HopLabel {
        let count = self.jumps.len() + 1;
        myxterm_ssh::HopLabel {
            index: count - 1,
            count,
            host: self.hop.host.clone(),
            port: self.hop.port,
            user: self.hop.user.clone(),
        }
    }

    pub fn label(&self) -> String {
        let mut s = self.hop.label();
        if !self.jumps.is_empty() {
            let via: Vec<String> = self.jumps.iter().map(Hop::label).collect();
            s.push_str(" via ");
            s.push_str(&via.join(", "));
        }
        match &self.proxy {
            Some(Proxy::Server(p)) => {
                s.push_str(&format!(" through {} {}:{}", p.kind.name(), p.host, p.port))
            }
            Some(Proxy::Command(argv)) => {
                s.push_str(" through ");
                s.push_str(argv.first().map(String::as_str).unwrap_or("proxy command"));
            }
            None => {}
        }
        s
    }

    /// The engine configuration. Validation of hosts and users happens in `myxterm_ssh::connect`.
    pub fn connect_config(&self) -> ConnectConfig {
        let mut target = self.hop.config();
        // The target only: a jump host never gets this session's legacy algorithms (#346 M5.2).
        target.legacy = self.legacy;
        let mut c = ConnectConfig::new(target, self.known_hosts.clone());
        c.jumps = self.jumps.iter().map(Hop::config).collect();
        c.agent = self.agent.clone();
        c.proxy = self.proxy.clone();
        c.unattended = self.unattended;
        c.replaced_host_keys = self.replaced.clone();
        if let Some(t) = self.timeout {
            c.timeout = t;
        }
        if let Some(i) = self.keepalive {
            c.keepalive = Some(Keepalive {
                interval: i,
                ..Keepalive::default()
            });
        }
        c
    }

    /// Where "Trust and save" writes: the first known_hosts file.
    pub fn save_file(&self) -> Option<&PathBuf> {
        self.known_hosts.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_carries_chain_and_options() {
        let mut t = Target::new(Hop::new("db.example", 2222, "root"), vec!["/tmp/kh".into()]);
        t.hop.identity_files.push("/k/id".into());
        t.hop
            .default_identity_files
            .push("/home/me/.ssh/id_ed25519".into());
        t.jumps.push(Hop::new("bastion", 22, "ops"));
        t.keepalive = Some(Duration::from_secs(10));
        t.timeout = Some(Duration::from_secs(7));
        assert_eq!(t.label(), "root@db.example:2222 via ops@bastion");
        let c = t.connect_config();
        assert_eq!(c.target.host, "db.example");
        assert_eq!(c.target.port, 2222);
        assert_eq!(c.target.identity_files, vec![PathBuf::from("/k/id")]);
        assert_eq!(
            c.target.default_identity_files,
            vec![PathBuf::from("/home/me/.ssh/id_ed25519")],
            "default identities stay apart from the configured key (BUG-056)"
        );
        assert_eq!(c.jumps.len(), 1);
        assert_eq!(c.jumps[0].user, "ops");
        assert!(c.jumps[0].identity_files.is_empty());
        assert_eq!(c.timeout, Duration::from_secs(7));
        assert_eq!(c.keepalive.unwrap().interval, Duration::from_secs(10));
        assert_eq!(c.known_hosts, vec![PathBuf::from("/tmp/kh")]);
        assert_eq!(t.save_file(), Some(&PathBuf::from("/tmp/kh")));
        assert!(c.proxy.is_none());
    }

    #[test]
    fn legacy_algorithms_go_to_the_target_hop_only() {
        let mut t = Target::new(Hop::new("old-switch", 22, "admin"), vec!["/tmp/kh".into()]);
        t.jumps.push(Hop::new("bastion", 22, "ops"));
        t.jumps.push(Hop::new("bastion2", 22, "ops"));
        t.legacy = LegacyAlgorithms {
            sha1_kex: true,
            hmac_sha1: true,
            ..LegacyAlgorithms::default()
        };
        let c = t.connect_config();
        assert_eq!(c.target.legacy, t.legacy);
        assert!(c.jumps.iter().all(|j| !j.legacy.any()));
    }

    #[test]
    fn proxy_is_passed_on_and_shown_in_the_label() {
        let mut t = Target::new(Hop::new("db", 22, "root"), vec!["/tmp/kh".into()]);
        t.proxy = Some(Proxy::Server(myxterm_ssh::ProxyServer {
            kind: myxterm_ssh::ProxyKind::Socks5,
            host: "proxy.corp".into(),
            port: 1080,
            auth: None,
        }));
        assert_eq!(t.label(), "root@db through socks5 proxy.corp:1080");
        assert_eq!(t.connect_config().proxy, t.proxy);
        t.proxy = Some(Proxy::Command(vec!["aws".into(), "ssm".into()]));
        assert_eq!(t.label(), "root@db through aws");
    }
}
