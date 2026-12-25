//! Grants and pins (design 7.1–7.4, review R2-M2, R2-M3, R2-M4).
//!
//! A grant gives one paired client access to a snapshot of profiles, with an expiry and per-profile **pins**: the full
//! resolved connection identity taken when the human created the grant. Agent connections are built **from the pin**;
//! the live profile is only compared with it, and any difference (or a looser class) suspends the grant. Approval
//! state is never part of a grant: loosening lives in memory only ([`crate::approval`]).
//!
//! `agent_grants.toml` is a plain file the agent can write. It is refused whole on any error; a grant in it for a class
//! that is not grantable, or with a lifetime beyond its class's maximum, refuses the file. A forged grant yields at most
//! approval cards for a host the human did not choose, and the start-up review lists every grant (review R2-M11).

use myxterm_sessions::EnvClass;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Largest grants file read.
const MAX_FILE: u64 = 1024 * 1024;
/// File format version.
const VERSION: u32 = 1;
/// Most grants in the file, and profiles in one grant.
pub const MAX_GRANTS: usize = 256;
pub const MAX_PROFILES_PER_GRANT: usize = 500;

/// A paired client id: a short slug such as `opencode-7f3a`. Checked before it names an endpoint, a Credential
/// Manager account or a log line (review Q7).
pub fn valid_client_id(id: &str) -> bool {
    let b = id.as_bytes();
    (3..=48).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && !id.ends_with('-')
}

/// A profile id as `crates/sessions` stores it: printable ASCII without spaces, at most 128 bytes.
pub fn valid_profile_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_graphic())
}

/// Which auth methods a hop may use, after defaulting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MethodsPin {
    pub agent: bool,
    pub key_files: bool,
    pub password: bool,
    pub keyboard_interactive: bool,
}

/// The legacy-algorithm switches of a hop (turning one on is a loosening). One field per switch of the SSH engine's
/// `LegacyAlgorithms`, same names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyPin {
    pub sha1_kex: bool,
    pub group1_kex: bool,
    pub ssh_rsa_host_key: bool,
    pub cbc_ciphers: bool,
    pub hmac_sha1: bool,
    pub rsa_sha1_user_sig: bool,
}

/// One hop (a jump host or the target), resolved and defaulted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HopPin {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Saved credential id, if the hop signs in with one.
    #[serde(default)]
    pub credential: Option<String>,
    /// Absolute, expanded paths.
    #[serde(default)]
    pub identity_files: Vec<String>,
    /// Certificate files the session chose (SSH-006), absolute and expanded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub certificate_files: Vec<String>,
    pub default_identities: bool,
    #[serde(default)]
    pub identity_fingerprints: Vec<String>,
    pub methods: MethodsPin,
    pub legacy: LegacyPin,
    /// The verified host key, OpenSSH public-key text (`ssh-ed25519 AAAA…`). Empty in a live profile (keys are
    /// learned on the wire); required in a grant.
    #[serde(default)]
    pub host_key: String,
    /// The human ticked "this saved password may be sent to port N" for a hop whose port is not 22 (step-3 review
    /// M5): the vault's scope names hosts, not ports. A grant-only choice, never part of a live profile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub password_to_port: bool,
}

impl HopPin {
    /// Whether this hop's saved password may be sent at all: only on port 22, or with the human's tick.
    pub fn password_port_ok(&self) -> bool {
        self.port == 22 || self.password_to_port
    }
}

/// A proxy in front of the first hop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyPin {
    /// `socks5` or `http`.
    pub kind: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub credential: Option<String>,
}

/// Where the SSH agent is, for hops that use it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentPin {
    Env,
    Disabled,
    Path(String),
}

/// The label a profile's class came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelPin {
    /// The tag as stored on the profile (`None` = unset).
    #[serde(default)]
    pub tag: Option<String>,
    /// The custom label definition, if the tag names one.
    #[serde(default)]
    pub production_like: bool,
    #[serde(default)]
    pub lab_class: bool,
}

/// Everything that decides where an agent connection goes and how strongly it is checked, for one profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilePin {
    pub profile_id: String,
    /// Display only (sanitised wherever shown); a rename does not suspend.
    pub name: String,
    /// `LAB`, `STG`, `PROD`.
    pub class: String,
    pub label: LabelPin,
    /// `builtin` only in v1.
    pub engine: String,
    pub target: HopPin,
    #[serde(default)]
    pub jumps: Vec<HopPin>,
    #[serde(default)]
    pub proxy: Option<ProxyPin>,
    #[serde(default)]
    pub proxy_command: Vec<String>,
    pub agent: AgentPin,
    /// The session's notes for agents, copied at Save and shown in full there and in the start-up review (Fable
    /// 3d-2 Q8). Only this copy is ever served. Not a pin: a later edit of the session's notes does not reach the
    /// agent and does not suspend the grant; the human grants again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

/// Longest notes for agents, in characters.
pub const MAX_AGENT_NOTES: usize = 500;

impl ProfilePin {
    pub fn class(&self) -> Option<EnvClass> {
        EnvClass::parse(&self.class)
    }

    /// The hops in chain order (nearest jump first, target last).
    pub fn hops(&self) -> impl Iterator<Item = &HopPin> {
        self.jumps.iter().chain(std::iter::once(&self.target))
    }
}

/// One changed pin, for the audit record and the review screen (old and new value side by side).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinChange {
    pub field: String,
    pub old: String,
    pub new: String,
}

/// What comparing a grant's pin with the live profile found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinCheck {
    Unchanged,
    /// The class became stricter but stays grantable: applies at once (repeat windows end).
    Stricter(EnvClass),
    /// The profile is no longer grantable (it became PROD, or is no longer a built-in-engine SSH profile).
    NotGrantable,
    /// Something that decides identity or strength changed, or the class became looser: suspend.
    Suspend(Vec<PinChange>),
}

fn diff<T: PartialEq + std::fmt::Debug>(out: &mut Vec<PinChange>, field: &str, a: &T, b: &T) {
    if a != b {
        out.push(PinChange {
            field: field.to_string(),
            old: format!("{a:?}"),
            new: format!("{b:?}"),
        });
    }
}

fn diff_hop(out: &mut Vec<PinChange>, at: &str, pinned: &HopPin, live: &HopPin) {
    // Exhaustive destructuring: a field added to HopPin does not compile here until someone decides about it.
    let HopPin {
        host,
        port,
        user,
        credential,
        identity_files,
        certificate_files,
        default_identities,
        identity_fingerprints,
        methods,
        legacy,
        host_key: _, // compared on the wire by the engine, never against a live profile
        password_to_port: _, // the human's grant-only choice, not part of the profile
    } = pinned;
    diff(out, &format!("{at}.host"), host, &live.host);
    diff(out, &format!("{at}.port"), port, &live.port);
    diff(out, &format!("{at}.user"), user, &live.user);
    diff(
        out,
        &format!("{at}.credential"),
        credential,
        &live.credential,
    );
    diff(
        out,
        &format!("{at}.identity_files"),
        identity_files,
        &live.identity_files,
    );
    diff(
        out,
        &format!("{at}.certificate_files"),
        certificate_files,
        &live.certificate_files,
    );
    diff(
        out,
        &format!("{at}.default_identities"),
        default_identities,
        &live.default_identities,
    );
    diff(
        out,
        &format!("{at}.identity_fingerprints"),
        identity_fingerprints,
        &live.identity_fingerprints,
    );
    diff(out, &format!("{at}.methods"), methods, &live.methods);
    diff(out, &format!("{at}.legacy"), legacy, &live.legacy);
}

/// Compares a grant's pin with the profile as it resolves now (`live`, whose host keys are empty) and its class now.
pub fn check_pin(pinned: &ProfilePin, live: &ProfilePin, live_class: EnvClass) -> PinCheck {
    let ProfilePin {
        profile_id,
        name: _, // display only
        class,
        label,
        engine,
        target,
        jumps,
        proxy,
        proxy_command,
        agent,
        notes: _, // not a pin (Q8): a change does not reach the agent
    } = pinned;
    let mut changes = Vec::new();
    diff(&mut changes, "profile_id", profile_id, &live.profile_id);
    diff(&mut changes, "engine", engine, &live.engine);
    diff_hop(&mut changes, "target", target, &live.target);
    if jumps.len() != live.jumps.len() {
        diff(&mut changes, "jumps", &jumps.len(), &live.jumps.len());
    } else {
        for (i, (a, b)) in jumps.iter().zip(&live.jumps).enumerate() {
            diff_hop(&mut changes, &format!("jump{}", i + 1), a, b);
        }
    }
    diff(&mut changes, "proxy", proxy, &live.proxy);
    diff(
        &mut changes,
        "proxy_command",
        proxy_command,
        &live.proxy_command,
    );
    diff(&mut changes, "agent", agent, &live.agent);
    let Some(pinned_class) = EnvClass::parse(class) else {
        return PinCheck::Suspend(vec![PinChange {
            field: "class".into(),
            old: class.clone(),
            new: live_class.as_str().into(),
        }]);
    };
    if live_class.looser_than(pinned_class) {
        changes.push(PinChange {
            field: "class".into(),
            old: pinned_class.as_str().into(),
            new: live_class.as_str().into(),
        });
    } else if live_class == pinned_class {
        // The label the class came from changed without changing the class: still a change of a pinned value.
        diff(&mut changes, "label", label, &live.label);
    }
    if !crate::rules::rules(live_class).grantable || live.engine != "builtin" {
        return PinCheck::NotGrantable;
    }
    if !changes.is_empty() {
        return PinCheck::Suspend(changes);
    }
    if pinned_class.looser_than(live_class) {
        return PinCheck::Stricter(live_class);
    }
    PinCheck::Unchanged
}

/// What a grant allows in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Exec,
}

/// How the grant's profiles were chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Scope {
    /// One profile.
    Profile,
    /// A snapshot of a folder's profiles taken when the human clicked; later additions are not covered.
    FolderSnapshot { folder: Vec<String> },
}

/// One grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub id: String,
    pub client: String,
    /// RFC 3339 UTC.
    pub created: String,
    pub expires: String,
    pub scope: Scope,
    pub capabilities: Vec<Capability>,
    /// MyXterm sends host addresses to the agent only when set (ADR-0016 R7).
    #[serde(default)]
    pub show_addresses: bool,
    /// Lower limits than the defaults, never higher (design 6.1).
    #[serde(default)]
    pub max_output_bytes: Option<u32>,
    #[serde(default)]
    pub timeout_s: Option<u32>,
    pub profiles: Vec<ProfilePin>,
}

/// Why a grants file or a grant was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantError {
    File(String),
    Invalid { grant: String, why: String },
}

impl std::fmt::Display for GrantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrantError::File(why) => write!(f, "{why}"),
            GrantError::Invalid { grant, why } => write!(f, "grant {grant}: {why}"),
        }
    }
}

impl std::error::Error for GrantError {}

fn parse_ts(s: &str) -> Option<jiff::Timestamp> {
    s.parse().ok()
}

impl Grant {
    pub fn expires_at(&self) -> Option<jiff::Timestamp> {
        parse_ts(&self.expires)
    }

    pub fn is_expired(&self, now: jiff::Timestamp) -> bool {
        self.expires_at().is_none_or(|e| e <= now)
    }

    /// The strictest class among the grant's profiles decides the lifetime limit.
    fn strictest_class(&self) -> Option<EnvClass> {
        let mut out: Option<EnvClass> = None;
        for p in &self.profiles {
            let c = p.class()?;
            out = Some(match out {
                None => c,
                Some(o) if o.looser_than(c) => c,
                Some(o) => o,
            });
        }
        out
    }

    /// Every rule a grant on disk must meet.
    pub fn validate(&self) -> Result<(), GrantError> {
        let bad = |why: &str| GrantError::Invalid {
            grant: crate::text::sanitise_line(&self.id, 40),
            why: why.into(),
        };
        if !(1..=64).contains(&self.id.len())
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(bad("bad id"));
        }
        if !valid_client_id(&self.client) {
            return Err(bad("bad client id"));
        }
        if self.capabilities != [Capability::Exec] {
            return Err(bad("v1 grants allow exec only"));
        }
        if self.profiles.is_empty() || self.profiles.len() > MAX_PROFILES_PER_GRANT {
            return Err(bad("no profiles, or too many"));
        }
        if matches!(self.scope, Scope::Profile) && self.profiles.len() != 1 {
            return Err(bad("a profile grant covers exactly one profile"));
        }
        let (Some(created), Some(expires)) = (parse_ts(&self.created), parse_ts(&self.expires))
        else {
            return Err(bad("bad timestamps"));
        };
        let class = self.strictest_class().ok_or_else(|| bad("bad class"))?;
        for p in &self.profiles {
            let c = p.class().ok_or_else(|| bad("bad class"))?;
            if !crate::rules::rules(c).grantable {
                return Err(bad("a profile of this class can't be granted"));
            }
            if !valid_profile_id(&p.profile_id) || p.engine != "builtin" {
                return Err(bad("bad profile"));
            }
            if p.hops().any(|h| h.host_key.trim().is_empty()) {
                return Err(bad("a hop has no pinned host key"));
            }
            if p.notes != crate::text::sanitise_notes(&p.notes, MAX_AGENT_NOTES) {
                return Err(bad("notes for agents not as saved"));
            }
        }
        let max = crate::rules::rules(class).max_lifetime;
        let life = expires.duration_since(created);
        let max = jiff::SignedDuration::try_from(max).map_err(|_| bad("lifetime"))?;
        if life <= jiff::SignedDuration::ZERO || life > max {
            return Err(bad("lifetime beyond the class maximum"));
        }
        if self
            .max_output_bytes
            .is_some_and(|m| m as usize > crate::rules::limits::OUTPUT_MAX)
            || self
                .timeout_s
                .is_some_and(|t| t > crate::rules::limits::TIMEOUT_MAX_S)
        {
            return Err(bad("a limit above the maximum"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default, rename = "grant")]
    grants: Vec<Grant>,
}

/// The grants, as read from or written to `agent_grants.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    list: Vec<Grant>,
}

impl Grants {
    pub fn new(list: Vec<Grant>) -> Result<Grants, GrantError> {
        if list.len() > MAX_GRANTS {
            return Err(GrantError::File("too many grants".into()));
        }
        let mut ids = std::collections::HashSet::new();
        for g in &list {
            g.validate()?;
            if !ids.insert(g.id.clone()) {
                return Err(GrantError::File("duplicate grant id".into()));
            }
        }
        Ok(Grants { list })
    }

    pub fn list(&self) -> &[Grant] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&Grant> {
        self.list.iter().find(|g| g.id == id)
    }

    /// Adds a grant the human created in the running app.
    pub fn add(&mut self, g: Grant) -> Result<(), GrantError> {
        g.validate()?;
        if self.get(&g.id).is_some() || self.list.len() >= MAX_GRANTS {
            return Err(GrantError::File(
                "duplicate grant id, or too many grants".into(),
            ));
        }
        self.list.push(g);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Option<Grant> {
        let i = self.list.iter().position(|g| g.id == id)?;
        Some(self.list.remove(i))
    }

    pub fn remove_client(&mut self, client: &str) -> Vec<Grant> {
        let (gone, keep) = std::mem::take(&mut self.list)
            .into_iter()
            .partition(|g| g.client == client);
        self.list = keep;
        gone
    }

    /// The live (unexpired) grants of `client` that cover `profile_id`.
    pub fn covering<'a>(
        &'a self,
        client: &'a str,
        profile_id: &'a str,
        now: jiff::Timestamp,
    ) -> impl Iterator<Item = (&'a Grant, &'a ProfilePin)> + 'a {
        self.list
            .iter()
            .filter(move |g| g.client == client && !g.is_expired(now))
            .filter_map(move |g| {
                g.profiles
                    .iter()
                    .find(|p| p.profile_id == profile_id)
                    .map(|p| (g, p))
            })
    }

    pub fn to_toml(&self) -> String {
        let f = File {
            version: VERSION,
            grants: self.list.clone(),
        };
        format!(
            "# MyXterm AI agent grants. Approval shortcuts are never stored here.\n{}",
            toml::to_string_pretty(&f).unwrap_or_default()
        )
    }

    pub fn from_toml(text: &str) -> Result<Grants, GrantError> {
        let f: File = toml::from_str(text).map_err(|e| {
            GrantError::File(format!(
                "not a MyXterm grants file: {}",
                e.message().lines().next().unwrap_or("unreadable")
            ))
        })?;
        if f.version != VERSION {
            return Err(GrantError::File(format!(
                "grants file version {} (this MyXterm reads version {VERSION})",
                f.version
            )));
        }
        Grants::new(f.grants)
    }

    /// Loads `path`; a missing file is no grants. Anything invalid refuses the file whole.
    pub fn load(path: &Path) -> Result<Grants, GrantError> {
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Grants::default()),
            Err(e) => return Err(GrantError::File(format!("can't read grants: {e}"))),
        };
        if meta.len() > MAX_FILE {
            return Err(GrantError::File("the grants file is too large".into()));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| GrantError::File(format!("can't read grants: {e}")))?;
        Grants::from_toml(&text)
    }

    /// Writes atomically, owner-only.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        myxterm_paths::store::write_atomic(path, self.to_toml().as_bytes(), true)
    }
}

/// The grants file in the data folder.
pub const FILE_NAME: &str = "agent_grants.toml";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn hop(host: &str) -> HopPin {
        HopPin {
            host: host.into(),
            port: 22,
            user: "agent".into(),
            credential: None,
            identity_files: vec!["/home/u/.ssh/id_ed25519".into()],
            certificate_files: vec![],
            default_identities: false,
            identity_fingerprints: vec![],
            methods: MethodsPin {
                key_files: true,
                ..MethodsPin::default()
            },
            legacy: LegacyPin::default(),
            host_key:
                "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"
                    .into(),
            password_to_port: false,
        }
    }

    pub fn pin(id: &str, class: EnvClass) -> ProfilePin {
        ProfilePin {
            profile_id: id.into(),
            name: format!("web-{id}"),
            class: class.as_str().into(),
            label: LabelPin {
                tag: Some("lab".into()),
                production_like: false,
                lab_class: class == EnvClass::Lab,
            },
            engine: "builtin".into(),
            target: hop("web.example.test"),
            jumps: vec![hop("bastion.example.test")],
            proxy: None,
            proxy_command: vec![],
            agent: AgentPin::Disabled,
            notes: String::new(),
        }
    }

    pub fn grant(id: &str, client: &str, class: EnvClass) -> Grant {
        Grant {
            id: id.into(),
            client: client.into(),
            created: "2026-12-19T10:00:00Z".into(),
            expires: "2026-12-19T11:00:00Z".into(),
            scope: Scope::Profile,
            capabilities: vec![Capability::Exec],
            show_addresses: false,
            max_output_bytes: None,
            timeout_s: None,
            profiles: vec![pin("p1", class)],
        }
    }

    fn live(p: &ProfilePin) -> ProfilePin {
        let mut l = p.clone();
        for h in std::iter::once(&mut l.target).chain(l.jumps.iter_mut()) {
            h.host_key.clear();
        }
        l
    }

    #[test]
    fn client_and_profile_ids() {
        assert!(valid_client_id("opencode-7f3a"));
        for bad in ["", "ab", "Opencode", "-x-", "a b", "x/../y", "abc-", "ünï"] {
            assert!(!valid_client_id(bad), "{bad}");
        }
        assert!(valid_profile_id("5b0c1f2e"));
        assert!(!valid_profile_id("a b"));
    }

    #[test]
    fn an_unchanged_profile_passes() {
        let p = pin("p1", EnvClass::Stg);
        assert_eq!(check_pin(&p, &live(&p), EnvClass::Stg), PinCheck::Unchanged);
    }

    #[test]
    fn any_identity_change_suspends() {
        let p = pin("p1", EnvClass::Lab);
        type Edit = Box<dyn Fn(&mut ProfilePin)>;
        let edits: Vec<Edit> = vec![
            Box::new(|l| l.target.host = "evil.example.test".into()),
            Box::new(|l| l.target.port = 2222),
            Box::new(|l| l.target.user = "root".into()),
            Box::new(|l| l.target.credential = Some("c9".into())),
            Box::new(|l| l.target.identity_files.push("/tmp/k".into())),
            Box::new(|l| l.target.certificate_files.push("/tmp/c".into())),
            Box::new(|l| l.target.default_identities = true),
            Box::new(|l| l.target.methods.password = true),
            Box::new(|l| l.target.legacy.cbc_ciphers = true),
            Box::new(|l| l.jumps[0].host = "other-bastion".into()),
            Box::new(|l| l.jumps.clear()),
            Box::new(|l| {
                l.proxy = Some(ProxyPin {
                    kind: "socks5".into(),
                    host: "127.0.0.1".into(),
                    port: 1080,
                    username: None,
                    credential: None,
                })
            }),
            Box::new(|l| l.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()]),
            Box::new(|l| l.agent = AgentPin::Env),
        ];
        for (i, e) in edits.iter().enumerate() {
            let mut l = live(&p);
            e(&mut l);
            assert!(
                matches!(check_pin(&p, &l, EnvClass::Lab), PinCheck::Suspend(c) if !c.is_empty()),
                "edit {i}"
            );
        }
        // A rename does not.
        let mut l = live(&p);
        l.name = "renamed".into();
        assert_eq!(check_pin(&p, &l, EnvClass::Lab), PinCheck::Unchanged);
        // Nor does an edit of the notes for agents (Q8: it does not reach the agent; the human grants again).
        let mut l = live(&p);
        l.notes = "new advice".into();
        assert_eq!(check_pin(&p, &l, EnvClass::Lab), PinCheck::Unchanged);
    }

    /// Q8: a grant holds its notes only as saved (sanitised, bounded); a hand-edited file with escapes is refused.
    #[test]
    fn notes_in_a_grant_must_be_as_saved() {
        let mut g = grant("g1", "opencode-7f3a", EnvClass::Lab);
        g.profiles[0].notes = "restart with systemctl".into();
        assert!(g.validate().is_ok());
        g.profiles[0].notes = "x\x1b]52;c;AAAA\x07".into();
        assert!(g.validate().is_err());
        g.profiles[0].notes = "y".repeat(MAX_AGENT_NOTES + 1);
        assert!(g.validate().is_err());
    }

    #[test]
    fn class_changes() {
        let p = pin("p1", EnvClass::Stg);
        // Looser: suspend.
        assert!(matches!(
            check_pin(&p, &live(&p), EnvClass::Lab),
            PinCheck::Suspend(_)
        ));
        // Stricter but grantable: applies at once.
        let p = pin("p1", EnvClass::Lab);
        let mut l = live(&p);
        l.label.lab_class = false;
        assert_eq!(
            check_pin(&p, &l, EnvClass::Stg),
            PinCheck::Stricter(EnvClass::Stg)
        );
        // PROD: not grantable any more.
        assert_eq!(
            check_pin(&p, &live(&p), EnvClass::Prod),
            PinCheck::NotGrantable
        );
        // System OpenSSH engine: not grantable.
        let mut l = live(&p);
        l.engine = "openssh".into();
        assert_eq!(check_pin(&p, &l, EnvClass::Lab), PinCheck::NotGrantable);
    }

    #[test]
    fn grants_file_round_trip_and_rules() {
        let g = grant("g1", "opencode-7f3a", EnvClass::Stg);
        let gs = Grants::new(vec![g.clone()]).unwrap();
        let back = Grants::from_toml(&gs.to_toml()).unwrap();
        assert_eq!(back, gs);
        // PROD in a file refuses the file whole.
        let mut bad = g.clone();
        bad.profiles[0].class = "PROD".into();
        assert!(Grants::new(vec![g.clone(), bad]).is_err());
        // Lifetime beyond the class maximum.
        let mut long = g.clone();
        long.expires = "2027-01-19T10:00:00Z".into();
        assert!(long.validate().is_err());
        // Missing host key pin.
        let mut nokey = g.clone();
        nokey.profiles[0].jumps[0].host_key.clear();
        assert!(nokey.validate().is_err());
        // Unknown fields refuse the file.
        let text = gs.to_toml().replace(
            "show_addresses = false",
            "show_addresses = false\nauto_allow = true",
        );
        assert!(Grants::from_toml(&text).is_err());
        // Limits above the maximum.
        let mut lim = g.clone();
        lim.timeout_s = Some(10_000);
        assert!(lim.validate().is_err());
        // Bad client id.
        let mut c = g;
        c.client = "../x".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn covering_and_expiry() {
        let mut gs = Grants::default();
        gs.add(grant("g1", "opencode-7f3a", EnvClass::Lab)).unwrap();
        let t: jiff::Timestamp = "2026-12-19T10:30:00Z".parse().unwrap();
        assert_eq!(gs.covering("opencode-7f3a", "p1", t).count(), 1);
        assert_eq!(gs.covering("claude-91c2", "p1", t).count(), 0);
        assert_eq!(gs.covering("opencode-7f3a", "p2", t).count(), 0);
        let later: jiff::Timestamp = "2026-12-19T11:00:00Z".parse().unwrap();
        assert_eq!(gs.covering("opencode-7f3a", "p1", later).count(), 0);
        assert_eq!(gs.remove_client("opencode-7f3a").len(), 1);
        assert!(gs.list().is_empty());
    }

    #[test]
    fn save_and_load_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(Grants::load(&path).unwrap(), Grants::default());
        let gs = Grants::new(vec![grant("g1", "opencode-7f3a", EnvClass::Lab)]).unwrap();
        gs.save(&path).unwrap();
        assert_eq!(Grants::load(&path).unwrap(), gs);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
