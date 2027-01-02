//! What the agent service learns from the app (MCP-001 step 3d, design `MCP_STEP3_UI.md` 2): profiles from the app's
//! one resolver, stored passwords from the vault under its agent rules, and the paired clients file.
//!
//! - [`live_profile`] turns a saved session into the pin an agent connection would use, through the same resolver as
//!   a terminal tab (`connect::from_entry` → `SshTarget::builtin`), destructuring every field of the resolved target
//!   so a new connection setting does not compile without a decision here. Grant pins and live pins come from this one
//!   function, so they compare equal unless the session really changed.
//! - [`ProfilesAdapter`] answers the service from a map the UI thread rebuilds when the sessions, the labels or the
//!   grants change; it never blocks (the service calls it on its runtime threads).
//! - [`VaultSecrets`] releases a saved password only through `CredentialStore::release_for_agent` (exact host scope,
//!   saved user name, plain stored login passwords only, never for a proxy).

use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::grants::{
    AgentPin, HopPin, LabelPin, LegacyPin, MethodsPin, ProfilePin, ProxyPin, valid_client_id,
};
use myxterm_agent_service::connect::{SecretUse, Secrets};
use myxterm_agent_service::{LiveProfile, Profiles};
use myxterm_l10n::tr;
use myxterm_sessions::{Entry, Kind, LabelState, agent_class};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;

/// The keys an agent's connection is held to come from the SSH connections of a person; a Mosh sign-in records none.
pub(crate) fn no_mosh() -> &'static str {
    tr!(
        "Agents can't use Mosh sessions: MyXterm doesn't record their host keys for agents yet. Use an SSH session to the same host."
    )
}

/// The pin an agent connection to saved session `e` would use now, or why there is none (not SSH, not the built-in
/// engine, a setting the resolver refuses). Host keys are empty: a live profile never carries one (keys come from
/// the human's verified connections, step-3 review M4).
pub(crate) fn live_profile(
    e: &Entry,
    labels: LabelState<'_>,
    default_user: Option<&str>,
) -> Result<LiveProfile, String> {
    if e.kind == Kind::Mosh {
        return Err(no_mosh().into());
    }
    if e.kind != Kind::Ssh {
        return Err(tr!("This is not an SSH session.").into());
    }
    crate::connect::asks_each_time(e)?;
    crate::connect::team_settled(e)?;
    let ssh = crate::connect::from_entry(e)?;
    if !ssh.is_builtin() {
        return Err(tr!("Only sessions on the built-in SSH engine can be used by agents.").into());
    }
    let t = ssh.builtin(default_user)?;
    let myxterm_sshterm::Target {
        hop,
        jumps,
        // The service checks the human's known_hosts only to refuse (Config::known_hosts); never part of the pin.
        known_hosts: _,
        agent,
        // Connection tuning, not where or how strongly the connection is checked.
        keepalive: _,
        timeout: _,
        // Terminal-only settings: agent connections are exec channels without a PTY.
        term: _,
        env: _,
        command: _,
        x11: _,
        x11_own: _,
        // Forwards belong to the human's tab that owns them, never to an agent connection.
        forwards: _,
        // The person's keys, lent to a server for the person's own tab: a connection of an AI agent never asks for it.
        agent_forward: _,
        // Whether a person is there to answer sign-in questions: how the broker asks, not where or how strongly the
        // connection is checked.
        unattended: _,
        // Hosts whose key the human replaced for one tab's next connection; never set on a resolved session.
        replaced: _,
        // Read from the session below (the resolved proxy drops the user name and credential on purpose), after a
        // check that both say the same (step-3d review S11).
        proxy: resolved_proxy,
        legacy,
    } = t;
    if !proxy_agrees(resolved_proxy.as_ref(), e) {
        return Err(tr!("This session's proxy settings do not resolve to one route.").into());
    }
    let class = agent_class(e.environment.as_deref(), labels);
    let (production_like, lab_class) = match (labels, e.environment.as_deref()) {
        (LabelState::Loaded(l), Some(tag)) => (l.is_production_like(tag), l.is_lab_class(tag)),
        _ => (false, false),
    };
    let hop_pin =
        |h: myxterm_sshterm::Hop, credential: Option<String>, legacy: LegacyPin| -> HopPin {
            let myxterm_sshterm::Hop {
                host,
                port,
                user,
                identity_files,
                default_identity_files,
                certificate_files,
            } = h;
            HopPin {
                host,
                port,
                user,
                methods: MethodsPin {
                    agent: !matches!(agent, myxterm_ssh::AgentSource::Disabled),
                    key_files: true,
                    // A password prompt can only be answered from the store (nobody types for an agent).
                    password: credential.is_some(),
                    // Never answered from the store (exec.rs): asking would only fail.
                    keyboard_interactive: false,
                },
                credential,
                identity_files: identity_files
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
                certificate_files: certificate_files
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
                default_identities: !default_identity_files.is_empty(),
                identity_fingerprints: Vec::new(),
                legacy,
                host_key: String::new(),
                password_to_port: false,
            }
        };
    let myxterm_ssh::LegacyAlgorithms {
        rsa_sha1_user_sig,
        sha1_kex,
        group1_kex,
        ssh_rsa_host_key,
        cbc_ciphers,
        hmac_sha1,
    } = legacy;
    let target_legacy = LegacyPin {
        sha1_kex,
        group1_kex,
        ssh_rsa_host_key,
        cbc_ciphers,
        hmac_sha1,
        rsa_sha1_user_sig,
    };
    let pin = ProfilePin {
        profile_id: e.id.clone(),
        name: e.name.clone(),
        class: class.as_str().to_string(),
        label: LabelPin {
            tag: e.environment.clone(),
            production_like,
            lab_class,
        },
        engine: "builtin".into(),
        // The session's saved credential signs in the target only; jump hosts have none of their own here.
        target: hop_pin(hop, e.credential.clone(), target_legacy),
        jumps: jumps
            .into_iter()
            .map(|j| hop_pin(j, None, LegacyPin::default()))
            .collect(),
        proxy: e.ssh.proxy.as_ref().map(|p| ProxyPin {
            kind: match p.kind {
                myxterm_sessions::ProxyKind::Socks5 => "socks5".into(),
                myxterm_sessions::ProxyKind::Http => "http".into(),
            },
            host: p.host.clone(),
            port: p.port,
            username: p.username.clone(),
            credential: p.credential.clone(),
        }),
        proxy_command: e.ssh.proxy_command.clone(),
        agent: match agent {
            myxterm_ssh::AgentSource::Env => AgentPin::Env,
            myxterm_ssh::AgentSource::Disabled => AgentPin::Disabled,
            myxterm_ssh::AgentSource::Path(p) => AgentPin::Path(p.to_string_lossy().into_owned()),
        },
        // Copied into the grant at Save, sanitised and bounded (Fable 3d-2 Q8); not compared as a pin.
        notes: myxterm_agent_policy::text::sanitise_notes(
            e.agent_notes.as_deref().unwrap_or(""),
            myxterm_agent_policy::grants::MAX_AGENT_NOTES,
        ),
    };
    Ok(LiveProfile {
        pin,
        class,
        folder: e.folder.clone(),
    })
}

/// The live profiles the service may ask about: only granted ones are kept (review S8).
#[derive(Default)]
pub(crate) struct ProfilesAdapter(RwLock<HashMap<String, LiveProfile>>);

impl ProfilesAdapter {
    /// Replaces the map (UI thread, when sessions, labels or grants change).
    pub(crate) fn set(&self, profiles: HashMap<String, LiveProfile>) {
        *self.0.write().unwrap_or_else(|p| p.into_inner()) = profiles;
    }
}

impl Profiles for ProfilesAdapter {
    fn live(&self, profile_id: &str) -> Option<LiveProfile> {
        self.0
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(profile_id)
            .cloned()
    }
}

/// The vault, for agent connections.
pub(crate) struct VaultSecrets;

impl Secrets for VaultSecrets {
    fn exact_scope_password(
        &self,
        credential: &str,
        host: &str,
        _port: u16, // the service checks the port against the pin (only 22 or the human's tick)
        user: &str,
        used_for: SecretUse,
    ) -> Option<myxterm_ssh::Secret> {
        let use_ = match used_for {
            SecretUse::SshHop(_) => myxterm_vault::credentials::AgentUse::SshHop,
            SecretUse::Proxy => return None,
        };
        // With this run's marks: a password a server refused isn't sent again.
        let store = crate::ssh_tab::opened_store().ok()?;
        let release = store.release_for_agent(credential, host, user, use_).ok()?;
        let text = std::str::from_utf8(release.secret.expose()).ok()?;
        Some(myxterm_ssh::Secret::new(text))
    }

    fn host_key_replaced(&self, host: &str, port: u16) -> bool {
        myxterm_sshterm::replaced::holds_secrets(host, port)
    }
}

/// The paired clients file (`agent_clients.toml`), written only by the app.
pub(crate) const CLIENTS_FILE: &str = "agent_clients.toml";
/// At most this many paired clients.
pub(crate) const MAX_CLIENTS: usize = 32;

/// One paired client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClientRecord {
    pub id: String,
    /// The name the human gave it (shown next to the id, never trusted).
    pub name: String,
    /// Which program it is for (`claude-code`, `codex`, `opencode`, or none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    pub created: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientsFile {
    version: u32,
    #[serde(default)]
    clients: Vec<ClientRecord>,
}

/// Whether the resolver's proxy and the session's proxy fields name the same route: the pin is built from the
/// session's fields, the connection from the pin, so a difference would pin something other than what the human's tab
/// uses. Fails closed.
fn proxy_agrees(resolved: Option<&myxterm_ssh::Proxy>, e: &Entry) -> bool {
    match (resolved, &e.ssh.proxy, e.ssh.proxy_command.is_empty()) {
        (None, None, true) => true,
        (Some(myxterm_ssh::Proxy::Server(r)), Some(p), true) => {
            r.host == p.host
                && r.port == p.port
                && matches!(
                    (&r.kind, &p.kind),
                    (
                        myxterm_ssh::ProxyKind::Socks5,
                        myxterm_sessions::ProxyKind::Socks5
                    ) | (
                        myxterm_ssh::ProxyKind::Http,
                        myxterm_sessions::ProxyKind::Http
                    )
                )
        }
        (Some(myxterm_ssh::Proxy::Command(c)), None, false) => *c == e.ssh.proxy_command,
        _ => false,
    }
}

/// Reads the clients file: missing is no clients; anything invalid refuses the file whole (it is never overwritten
/// then, and the service does not start: step-3 review M6).
pub(crate) fn load_clients(path: &Path) -> Result<Vec<ClientRecord>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    if text.len() > 64 * 1024 {
        return Err("the clients file is too large".into());
    }
    let f: ClientsFile = toml::from_str(&text).map_err(|e| e.to_string())?;
    if f.version != 1 {
        return Err(format!("unknown clients file version {}", f.version));
    }
    if f.clients.len() > MAX_CLIENTS {
        return Err("too many clients".into());
    }
    let mut seen = std::collections::HashSet::new();
    for c in &f.clients {
        if !valid_client_id(&c.id) || !seen.insert(c.id.clone()) {
            return Err(format!("bad or repeated client id {:?}", c.id));
        }
        if c.name.chars().count() > 64 {
            return Err("a client name is too long".into());
        }
    }
    Ok(f.clients)
}

/// Writes the clients file atomically.
pub(crate) fn save_clients(path: &Path, clients: &[ClientRecord]) -> std::io::Result<()> {
    let f = ClientsFile {
        version: 1,
        clients: clients.to_vec(),
    };
    let text = toml::to_string(&f).map_err(std::io::Error::other)?;
    myxterm_paths::store::write_atomic(path, text.as_bytes(), true)
}

/// Whether a profile of this class may be offered in a grant at all.
pub(crate) fn grantable(class: EnvClass) -> bool {
    myxterm_agent_policy::rules::rules(class).grantable
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_sessions::env_labels::EnvLabels;

    fn ssh_entry(env: Option<&str>) -> Entry {
        let mut e = Entry {
            id: "s1".into(),
            name: "lab-web".into(),
            host: "web1.lab.example".into(),
            user: Some("tester".into()),
            port: Some(2222),
            jump: Some("ops@bastion.lab.example".into()),
            environment: env.map(str::to_string),
            credential: Some("cred-1".into()),
            folder: vec!["lab".into()],
            kind: Kind::Ssh,
            ..Entry::default()
        };
        e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
        e
    }

    /// HOST_KEY_REPLACE_R3 N2: the app's vault for agents knows the hosts whose key was replaced on the card.
    #[test]
    fn agents_get_no_saved_password_for_a_replaced_host_key() {
        const HOST: &str = "replaced-n2.lab.example";
        assert!(!VaultSecrets.host_key_replaced(HOST, 22));
        assert!(myxterm_sshterm::replaced::note(HOST, 22));
        assert!(VaultSecrets.host_key_replaced("Replaced-N2.lab.example", 22));
        assert!(!VaultSecrets.host_key_replaced(HOST, 2222), "another key");
        myxterm_sshterm::replaced::withdraw(HOST, 22);
        assert!(!VaultSecrets.host_key_replaced(HOST, 22));
    }

    #[test]
    fn a_built_in_ssh_session_becomes_a_pin_with_every_hop() {
        // "lab" is LAB only once the human marked it lab-class (review R2-M2); unmarked it is STG.
        let mut labels = EnvLabels::new(Vec::new()).unwrap();
        labels.set_lab_class("lab", true).unwrap();
        let p = live_profile(&ssh_entry(Some("lab")), LabelState::Loaded(&labels), None).unwrap();
        assert_eq!(p.class, EnvClass::Lab);
        assert_eq!(p.pin.target.host, "web1.lab.example");
        assert_eq!(p.pin.target.port, 2222);
        assert_eq!(p.pin.target.user, "tester");
        assert_eq!(p.pin.target.credential.as_deref(), Some("cred-1"));
        assert!(
            p.pin.target.methods.password,
            "a saved password can sign in"
        );
        assert!(!p.pin.target.methods.keyboard_interactive);
        assert!(
            p.pin.target.host_key.is_empty(),
            "a live pin never carries a key"
        );
        assert_eq!(p.pin.jumps.len(), 1);
        assert_eq!(p.pin.jumps[0].user, "ops");
        assert!(p.pin.jumps[0].credential.is_none());
        assert!(!p.pin.jumps[0].methods.password);
        assert_eq!(p.pin.engine, "builtin");
    }

    /// Step-3d review S11: the pin's proxy is the one the resolver uses, or there is no pin.
    #[test]
    fn the_pinned_proxy_is_the_resolved_one() {
        let labels = EnvLabels::new(Vec::new()).unwrap();
        let mut socks = ssh_entry(Some("lab"));
        socks.ssh.proxy = Some(myxterm_sessions::Proxy {
            kind: myxterm_sessions::ProxyKind::Socks5,
            host: "proxy.lab.example".into(),
            port: 1080,
            username: None,
            credential: None,
        });
        let p = live_profile(&socks, LabelState::Loaded(&labels), None).unwrap();
        let proxy = p.pin.proxy.expect("a pinned proxy");
        assert_eq!((proxy.kind.as_str(), proxy.port), ("socks5", 1080));
        let mut command = ssh_entry(Some("lab"));
        command.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        let p = live_profile(&command, LabelState::Loaded(&labels), None).unwrap();
        assert_eq!(p.pin.proxy_command, vec!["nc", "%h", "%p"]);
        // Both at once resolve to one of them only: no pin.
        let mut both = socks.clone();
        both.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert!(live_profile(&both, LabelState::Loaded(&labels), None).is_err());
        assert!(!proxy_agrees(None, &socks));
        assert!(proxy_agrees(None, &ssh_entry(None)));
    }

    #[test]
    fn unset_and_unknown_tags_are_prod_and_other_kinds_are_refused() {
        let labels = EnvLabels::new(Vec::new()).unwrap();
        let unset = live_profile(&ssh_entry(None), LabelState::Loaded(&labels), None).unwrap();
        assert_eq!(unset.class, EnvClass::Prod);
        assert!(!grantable(unset.class));
        let unreadable =
            live_profile(&ssh_entry(Some("whatever")), LabelState::Unreadable, None).unwrap();
        assert_eq!(unreadable.class, EnvClass::Prod);
        let mut mosh = ssh_entry(Some("lab"));
        mosh.kind = Kind::Mosh;
        let why = live_profile(&mosh, LabelState::Loaded(&labels), None).unwrap_err();
        assert_eq!(why, no_mosh());
        let mut telnet = ssh_entry(Some("lab"));
        telnet.kind = Kind::Telnet;
        assert!(live_profile(&telnet, LabelState::Loaded(&labels), None).is_err());
        let mut system = ssh_entry(Some("lab"));
        system.ssh.engine = Some(myxterm_sessions::Engine::System);
        assert!(live_profile(&system, LabelState::Loaded(&labels), None).is_err());
    }

    #[test]
    fn the_same_session_gives_the_same_pin() {
        let labels = EnvLabels::new(Vec::new()).unwrap();
        let a = live_profile(&ssh_entry(Some("lab")), LabelState::Loaded(&labels), None).unwrap();
        let b = live_profile(&ssh_entry(Some("lab")), LabelState::Loaded(&labels), None).unwrap();
        assert_eq!(a.pin, b.pin);
        let mut moved = ssh_entry(Some("lab"));
        moved.port = Some(22);
        let c = live_profile(&moved, LabelState::Loaded(&labels), None).unwrap();
        assert_ne!(a.pin.target, c.pin.target);
    }

    #[test]
    fn the_clients_file_round_trips_and_a_bad_one_is_refused_whole() {
        let dir =
            std::env::temp_dir().join(format!("myxterm-agent-clients-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CLIENTS_FILE);
        assert_eq!(
            load_clients(&path).unwrap(),
            Vec::new(),
            "missing: no clients"
        );
        let c = ClientRecord {
            id: "opencode-7f3a".into(),
            name: "OpenCode on the laptop".into(),
            program: Some("opencode".into()),
            created: "2026-12-19T12:00:00Z".into(),
        };
        save_clients(&path, std::slice::from_ref(&c)).unwrap();
        assert_eq!(load_clients(&path).unwrap(), vec![c]);
        std::fs::write(
            &path,
            "version = 1\n[[clients]]\nid = \"Bad Id\"\nname = \"x\"\ncreated = \"t\"\n",
        )
        .unwrap();
        assert!(load_clients(&path).is_err());
        std::fs::write(&path, "version = 1\nsurprise = true\n").unwrap();
        assert!(load_clients(&path).is_err(), "unknown keys refuse the file");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
