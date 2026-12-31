//! Connection configuration. Everything is explicit: no `~/.ssh/config` is read here (the system-ssh path keeps that,
//! ADR-0004), and the known_hosts files to consult are passed in by the caller.

use crate::known_hosts::HostKeyPin;
use crate::proxy::Proxy;
use std::path::PathBuf;
use std::time::Duration;

/// Which authentication methods may be tried on a hop. Order is fixed: agent, key files, keyboard-interactive,
/// password. Keyboard-interactive comes before password (#359, as in OpenSSH and PuTTY): a server that offers both and
/// needs a second factor asks it only through keyboard-interactive. Each method is tried only if the server offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthMethods {
    pub agent: bool,
    pub key_files: bool,
    pub password: bool,
    pub keyboard_interactive: bool,
}

impl Default for AuthMethods {
    fn default() -> Self {
        AuthMethods {
            agent: true,
            key_files: true,
            password: true,
            keyboard_interactive: true,
        }
    }
}

/// Per-hop legacy switches (SSH-015 design, SSH_ENGINE_R1 §5, issue #346). All off by default; each is separate and
/// never enabled automatically after a failure. Legacy names are always offered **after** every modern one, so a
/// modern server negotiates exactly what it would without them. What was used is reported in
/// [`crate::HopInfo::legacy_used`]. The app sets them on the target hop only, never on a jump host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LegacyAlgorithms {
    /// Allow SHA-1 `ssh-rsa` user-authentication signatures for servers that accept nothing else.
    pub rsa_sha1_user_sig: bool,
    /// SHA-1 key exchange: `diffie-hellman-group14-sha1`, then `diffie-hellman-group-exchange-sha1` (groups under
    /// 2048 bits are still refused).
    pub sha1_kex: bool,
    /// `diffie-hellman-group1-sha1`: SHA-1 with a 1024-bit group, clearly weaker than `sha1_kex`.
    pub group1_kex: bool,
    /// `ssh-rsa` (SHA-1) host-key signatures, offered last.
    pub ssh_rsa_host_key: bool,
    /// AES in CBC mode (`aes128-cbc`, `aes192-cbc`, `aes256-cbc`). Never 3DES.
    pub cbc_ciphers: bool,
    /// `hmac-sha1-etm@openssh.com` and `hmac-sha1`.
    pub hmac_sha1: bool,
}

impl LegacyAlgorithms {
    /// Any switch is on.
    pub fn any(&self) -> bool {
        *self != LegacyAlgorithms::default()
    }

    /// Legacy key-exchange names, in the order they are offered (after every modern one).
    pub fn kex(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.sha1_kex {
            v.extend([LEGACY_KEX[0], LEGACY_KEX[1]]);
        }
        if self.group1_kex {
            v.push(LEGACY_KEX[2]);
        }
        v
    }

    pub fn host_keys(&self) -> &'static [&'static str] {
        if self.ssh_rsa_host_key {
            &["ssh-rsa"]
        } else {
            &[]
        }
    }

    pub fn ciphers(&self) -> &'static [&'static str] {
        if self.cbc_ciphers {
            LEGACY_CIPHERS
        } else {
            &[]
        }
    }

    pub fn macs(&self) -> &'static [&'static str] {
        if self.hmac_sha1 { LEGACY_MACS } else { &[] }
    }

    /// Short names of the switches that are on, for "legacy algorithms allowed: …".
    pub fn allowed(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.sha1_kex {
            v.push("SHA-1 key exchange");
        }
        if self.group1_kex {
            v.push("group1 key exchange");
        }
        if self.ssh_rsa_host_key {
            v.push("ssh-rsa host key");
        }
        if self.cbc_ciphers {
            v.push("CBC ciphers");
        }
        if self.hmac_sha1 {
            v.push("hmac-sha1");
        }
        if self.rsa_sha1_user_sig {
            v.push("SHA-1 RSA signatures");
        }
        v
    }

    /// The same switches for the system OpenSSH client, as `ssh -o` values (one structured argument each, never a
    /// shell word). `+` appends to OpenSSH's own defaults, so legacy names come after the modern ones there too.
    pub fn openssh_options(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut add = |key: &str, names: &[&str]| {
            if !names.is_empty() {
                out.push(format!("{key}=+{}", names.join(",")));
            }
        };
        add("KexAlgorithms", &self.kex());
        add("HostKeyAlgorithms", self.host_keys());
        add("Ciphers", self.ciphers());
        add("MACs", self.macs());
        if self.rsa_sha1_user_sig {
            add("PubkeyAcceptedAlgorithms", &["ssh-rsa"]);
        }
        out
    }
}

/// Every legacy key-exchange name a switch can add: group14-sha1, group-exchange-sha1, group1-sha1.
pub const LEGACY_KEX: &[&str] = &[
    "diffie-hellman-group14-sha1",
    "diffie-hellman-group-exchange-sha1",
    "diffie-hellman-group1-sha1",
];
/// Legacy ciphers a switch can add (AES-CBC only; no 3DES).
pub const LEGACY_CIPHERS: &[&str] = &["aes128-cbc", "aes192-cbc", "aes256-cbc"];
/// Legacy MACs a switch can add, EtM first as in OpenSSH.
pub const LEGACY_MACS: &[&str] = &["hmac-sha1-etm@openssh.com", "hmac-sha1"];

/// One SSH server in the chain (a jump host or the target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopConfig {
    /// Host name or address as the user wrote it. It is also the known_hosts lookup name.
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Private key files the user configured, tried in order after the agent. OpenSSH, PEM and PuTTY formats;
    /// `<path>-cert.pub` next to a key is used as its certificate. One that is missing or unreadable is reported
    /// ([`crate::Notice::KeyFileUnavailable`] and the attempted-methods list) and skipped.
    pub identity_files: Vec<PathBuf>,
    /// OpenSSH's default identities ([`crate::default_identity_files`]), tried after `identity_files` (a path already
    /// there is not offered twice). Missing or unreadable ones are skipped silently, as OpenSSH does.
    pub default_identity_files: Vec<PathBuf>,
    /// User certificates chosen for this hop (OpenSSH's `CertificateFile`), offered before anything else with whichever key
    /// of the agent or of the key files belongs to them. With one here, no `<key>-cert.pub` is looked for beside the keys.
    pub certificate_files: Vec<PathBuf>,
    /// If not empty, only agent identities with these SHA256 fingerprints (`SHA256:...`) are offered, in this order
    /// (OpenSSH's `IdentitiesOnly` idea). Key files are always offered.
    pub identity_fingerprints: Vec<String>,
    pub methods: AuthMethods,
    pub legacy: LegacyAlgorithms,
    /// Sent before the connection to this host, if that comes straight from this computer: never behind a proxy or
    /// another host ([`crate::timeline::HopRecord::not_knocked`] says so then).
    pub knocks: Option<crate::knock::Knocks>,
}

impl HopConfig {
    pub fn new(host: impl Into<String>, port: u16, user: impl Into<String>) -> HopConfig {
        HopConfig {
            host: host.into(),
            port,
            user: user.into(),
            identity_files: Vec::new(),
            default_identity_files: Vec::new(),
            certificate_files: Vec::new(),
            identity_fingerprints: Vec::new(),
            methods: AuthMethods::default(),
            legacy: LegacyAlgorithms::default(),
            knocks: None,
        }
    }

    pub fn with_identity_file(mut self, path: impl Into<PathBuf>) -> HopConfig {
        self.identity_files.push(path.into());
        self
    }

    pub fn with_methods(mut self, methods: AuthMethods) -> HopConfig {
        self.methods = methods;
        self
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let bad_host = self.host.is_empty()
            || self.host.len() > 255
            || self.host.starts_with('-')
            || self.host.chars().any(|c| {
                c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | ',' | '@')
            });
        if bad_host {
            return Err(format!("invalid host name {:?}", self.host));
        }
        if self.port == 0 {
            return Err("port 0".into());
        }
        // Printable, no whitespace (SSH_ENGINE_R1 F16: a user like "x target" must not make a jump prompt read like the
        // target). `@` stays allowed for PAM-gateway composite user names.
        if self.user.is_empty()
            || self.user.len() > 255
            || self
                .user
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        {
            return Err("invalid user name".into());
        }
        Ok(())
    }
}

/// Where the SSH agent is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSource {
    /// `SSH_AUTH_SOCK` on Unix; the OpenSSH agent pipe, then Pageant, on Windows.
    Env,
    /// An explicit Unix socket path (or Windows named pipe).
    Path(PathBuf),
    /// Never contact an agent (REG-030: a disabled agent receives zero connections).
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keepalive {
    /// Send a keepalive after this long without traffic from the server.
    pub interval: Duration,
    /// Close the connection after this many unanswered keepalives. Must be at least 1 (0 would mean "never give up").
    pub max_missed: usize,
}

impl Default for Keepalive {
    fn default() -> Self {
        Keepalive {
            interval: Duration::from_secs(30),
            max_missed: 3,
        }
    }
}

/// What an agent connection is built from: the resolved, pinned parts of a grant (see [`ConnectConfig::for_agent`]).
/// Everything else (timeouts, buffers) takes the engine's defaults.
#[derive(Debug, Clone)]
pub struct AgentConnectSpec {
    pub target: HopConfig,
    pub jumps: Vec<HopConfig>,
    /// Consulted only to refuse (revoked or changed entries).
    pub known_hosts: Vec<PathBuf>,
    pub agent: AgentSource,
    pub proxy: Option<Proxy>,
    /// One per hop, jumps first.
    pub pinned_host_keys: Vec<HostKeyPin>,
}

/// A host whose changed key was just replaced (see [`ConnectConfig::replaced_host_keys`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacedHost {
    pub host: String,
    pub port: u16,
}

impl ReplacedHost {
    pub fn is(&self, host: &str, port: u16) -> bool {
        self.port == port && self.host.eq_ignore_ascii_case(host)
    }
}

/// How long a server may take over the sign-in: OpenSSH's own `LoginGraceTime`, after which the server hangs up. Many
/// look up the client's name or ask a directory before their first answer, which takes 20 seconds and more where that
/// name server is out of reach (issue #555). The system `ssh` has no limit here at all.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(120);

/// Everything [`crate::connect`] needs.
#[derive(Debug, Clone)]
pub struct ConnectConfig {
    pub target: HopConfig,
    /// ProxyJump chain, nearest first (`-J a,b` is `[a, b]`). Each hop is reached through the previous one with
    /// `direct-tcpip`, verified against known_hosts and authenticated on its own.
    pub jumps: Vec<HopConfig>,
    /// known_hosts files consulted for every hop, in order. Nothing is written to them by connecting.
    pub known_hosts: Vec<PathBuf>,
    pub agent: AgentSource,
    /// Applies to TCP connect, to each jump channel open, and to the key exchange of each hop. Time spent waiting for the
    /// broker (the user typing) does not count.
    pub timeout: Duration,
    /// The same for the sign-in of each hop, where a longer `timeout` counts instead ([`SIGN_IN_TIMEOUT`]).
    pub sign_in_timeout: Duration,
    pub keepalive: Option<Keepalive>,
    /// Messages russh buffers per channel. Our per-channel pump drains this queue continuously, so it never fills.
    pub channel_buffer: usize,
    /// Memory backstop per channel (queued payload plus bookkeeping). A consumer that stops reading pauses its
    /// channel's sender through the SSH window ([`crate::channel::WINDOW`]) long before this; only an internal fault
    /// reaches it, and then that **channel** is closed with [`crate::ChannelCloseReason::Overflow`] (ADR-0004 point 5).
    /// Must be at least two windows.
    pub channel_byte_cap: usize,
    /// One budget per hop for all public-key offers (agent identities, key files, certificates). Servers count each
    /// refused offer against `MaxAuthTries` (OpenSSH default 6), so the default leaves room for a password or MFA prompt.
    pub max_key_offers: usize,
    /// How long to wait for the agent to answer (connect, list identities). A signature may wait for the user (touch,
    /// confirm) up to `agent_sign_timeout`; neither counts against `timeout`.
    pub agent_timeout: Duration,
    pub agent_sign_timeout: Duration,
    /// Unattended (`unattended`), a signature the agent holds longer than this means it is asking someone: the
    /// sign-in stops as [`crate::Error::AgentWaiting`] (issue #327). Default 4 s.
    pub unattended_agent_sign_timeout: Duration,
    /// How the first hop (the nearest jump host, or the target without jumps) is reached: a SOCKS5/HTTP proxy or a
    /// ProxyCommand child. `None` = direct TCP. Later hops always go through the previous hop.
    pub proxy: Option<Proxy>,
    /// Pinned mode (agent connections, ADR-0016 and review R2-M4): one host key per hop, in connection order (jumps,
    /// then the target). Each hop must present exactly its pinned key; the host-key algorithm offer comes from the pin
    /// alone; known_hosts can only refuse (revoked, changed), never accept or prompt; nothing is written anywhere. `None`
    /// = the normal known_hosts and broker flow.
    pub pinned_host_keys: Option<Vec<HostKeyPin>>,
    /// Hosts whose changed key the user replaced just before this connection ([`crate::KnownHosts::replace`]). Their key
    /// is in known_hosts now, but this one connection reports it as [`crate::HostKeyStatus::JustReplaced`], which is not
    /// "verified before": no stored secret goes to it (HOST_KEY_REPLACE_R1 M3). Set by the reconnect that follows the
    /// replace, never remembered here.
    pub replaced_host_keys: Vec<ReplacedHost>,
    /// Nobody is at the pane: an automatic reconnect (issue #327, Fable M4). Only what needs no person is tried: the
    /// agent and key files, never password or keyboard-interactive (a server may push an MFA request to a phone as
    /// soon as that method starts, before any answer), and never a security key (`sk-*`), which waits for a touch.
    /// Enforced here as well as by the caller's broker.
    pub unattended: bool,
    /// Test only: the window the engine's violation check assumes the peer was given, smaller than the one russh really
    /// grants, so an honest test server trips the check (FLOW_CONTROL_R1 Q6.10). Also lifts the two-window minimum of
    /// `channel_byte_cap`.
    #[cfg(feature = "test-fixture")]
    #[doc(hidden)]
    pub test_assumed_window: Option<u32>,
    /// Benchmark only: russh's upstream receipt-driven window (re-opened on arrival), for before/after numbers. Turns
    /// the violation check off (the peer then legitimately has more than we credited).
    #[cfg(feature = "test-fixture")]
    #[doc(hidden)]
    pub test_receipt_window: bool,
}

impl ConnectConfig {
    pub fn new(target: HopConfig, known_hosts: Vec<PathBuf>) -> ConnectConfig {
        ConnectConfig {
            target,
            jumps: Vec::new(),
            known_hosts,
            agent: AgentSource::Env,
            timeout: Duration::from_secs(15),
            sign_in_timeout: SIGN_IN_TIMEOUT,
            keepalive: Some(Keepalive::default()),
            channel_buffer: 64,
            channel_byte_cap: 16 * 1024 * 1024,
            max_key_offers: 5,
            agent_timeout: Duration::from_secs(5),
            agent_sign_timeout: Duration::from_secs(120),
            unattended_agent_sign_timeout: crate::client::UNATTENDED_AGENT_SIGN,
            proxy: None,
            pinned_host_keys: None,
            replaced_host_keys: Vec::new(),
            unattended: false,
            #[cfg(feature = "test-fixture")]
            test_assumed_window: None,
            #[cfg(feature = "test-fixture")]
            test_receipt_window: false,
        }
    }

    pub fn with_jump(mut self, hop: HopConfig) -> ConnectConfig {
        self.jumps.push(hop);
        self
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        for h in self.hops() {
            h.validate()?;
        }
        if self.known_hosts.is_empty() {
            return Err("no known_hosts file given; host keys can't be verified".into());
        }
        if self.keepalive.is_some_and(|k| k.max_missed == 0) {
            return Err("keepalive.max_missed must be at least 1".into());
        }
        if let Some(p) = &self.proxy {
            p.validate()?;
        }
        if let Some(pins) = &self.pinned_host_keys
            && pins.len() != self.hops().count()
        {
            return Err(format!(
                "{} pinned host keys for {} hops",
                pins.len(),
                self.hops().count()
            ));
        }
        #[cfg(feature = "test-fixture")]
        let fixture = self.test_assumed_window.is_some() || self.test_receipt_window;
        #[cfg(not(feature = "test-fixture"))]
        let fixture = false;
        // Below two windows an honest peer could reach the memory cap again (FLOW_CONTROL_R1 M3.4).
        let min = 2 * crate::channel::WINDOW as usize;
        if self.channel_byte_cap < min && !fixture {
            return Err(format!(
                "channel_byte_cap must be at least {} MiB (two SSH windows)",
                min / (1024 * 1024)
            ));
        }
        Ok(())
    }

    /// The connection of an AI-agent request (MCP-001, review R2-M3): built from a grant's pins only. Every field is
    /// named here (no `..`), so a field added to `ConnectConfig` does not reach agent connections without a decision.
    pub fn for_agent(spec: AgentConnectSpec) -> ConnectConfig {
        let AgentConnectSpec {
            target,
            jumps,
            known_hosts,
            agent,
            proxy,
            pinned_host_keys,
        } = spec;
        ConnectConfig {
            target,
            jumps,
            known_hosts,
            agent,
            timeout: Duration::from_secs(15),
            sign_in_timeout: SIGN_IN_TIMEOUT,
            keepalive: Some(Keepalive::default()),
            channel_buffer: 64,
            channel_byte_cap: 16 * 1024 * 1024,
            max_key_offers: 5,
            agent_timeout: Duration::from_secs(5),
            agent_sign_timeout: Duration::from_secs(120),
            unattended_agent_sign_timeout: crate::client::UNATTENDED_AGENT_SIGN,
            proxy,
            pinned_host_keys: Some(pinned_host_keys),
            replaced_host_keys: Vec::new(),
            unattended: false,
            #[cfg(feature = "test-fixture")]
            test_assumed_window: None,
            #[cfg(feature = "test-fixture")]
            test_receipt_window: false,
        }
    }

    /// Hops in connection order: jumps first, target last.
    pub(crate) fn hops(&self) -> impl Iterator<Item = &HopConfig> {
        self.jumps.iter().chain(std::iter::once(&self.target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_validation() {
        assert!(HopConfig::new("example.org", 22, "u").validate().is_ok());
        assert!(HopConfig::new("2001:db8::1", 22, "u").validate().is_ok());
        for bad in ["", "-oProxyCommand=x", "a b", "a\nb", "u@h", "a,b"] {
            assert!(HopConfig::new(bad, 22, "u").validate().is_err(), "{bad:?}");
        }
        assert!(HopConfig::new("h", 0, "u").validate().is_err());
        assert!(HopConfig::new("h", 22, "").validate().is_err());
        assert!(HopConfig::new("h", 22, "a\u{7}").validate().is_err());
        assert!(HopConfig::new("h", 22, "x target").validate().is_err());
        assert!(HopConfig::new("h", 22, "a\u{202E}b").validate().is_err());
        assert!(
            HopConfig::new("h", 22, "user@target@psm")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn legacy_switches_are_separate_and_map_to_openssh_options() {
        let none = LegacyAlgorithms::default();
        assert!(!none.any() && none.openssh_options().is_empty() && none.kex().is_empty());
        let mac_only = LegacyAlgorithms {
            hmac_sha1: true,
            ..none
        };
        assert_eq!(
            mac_only.openssh_options(),
            vec!["MACs=+hmac-sha1-etm@openssh.com,hmac-sha1".to_string()],
            "the MAC switch adds nothing else (#346)"
        );
        let all = LegacyAlgorithms {
            rsa_sha1_user_sig: true,
            sha1_kex: true,
            group1_kex: true,
            ssh_rsa_host_key: true,
            cbc_ciphers: true,
            hmac_sha1: true,
        };
        assert_eq!(
            all.openssh_options(),
            vec![
                "KexAlgorithms=+diffie-hellman-group14-sha1,diffie-hellman-group-exchange-sha1,diffie-hellman-group1-sha1",
                "HostKeyAlgorithms=+ssh-rsa",
                "Ciphers=+aes128-cbc,aes192-cbc,aes256-cbc",
                "MACs=+hmac-sha1-etm@openssh.com,hmac-sha1",
                "PubkeyAcceptedAlgorithms=+ssh-rsa",
            ]
        );
        assert!(!all.ciphers().iter().any(|c| c.contains("3des")));
        let g1 = LegacyAlgorithms {
            group1_kex: true,
            ..none
        };
        assert_eq!(g1.kex(), vec!["diffie-hellman-group1-sha1"]);
        assert_eq!(all.allowed().len(), 6);
    }

    #[test]
    fn connect_config_validation() {
        let mut c = ConnectConfig::new(HopConfig::new("h", 22, "u"), vec!["kh".into()]);
        assert!(c.validate().is_ok());
        c.keepalive = Some(Keepalive {
            max_missed: 0,
            ..Keepalive::default()
        });
        assert!(c.validate().is_err());
        c.keepalive = None;
        c.channel_byte_cap = 2 * crate::channel::WINDOW as usize - 1;
        assert!(c.validate().is_err());
        c.channel_byte_cap = 2 * crate::channel::WINDOW as usize;
        assert!(c.validate().is_ok());
        c.known_hosts.clear();
        assert!(c.validate().is_err());
    }
}
