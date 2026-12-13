//! Named, reusable credentials (VAULT-101).
//!
//! Storage is split (DES-005 B1):
//! - **The keychain item is authoritative.** Its value is a small versioned record: kind, user name, host scope and
//!   the secret ([`Record`] encoding below). Release decisions ([`CredentialStore::allows_host`],
//!   [`CredentialStore::release_for_host`]) read the scope from there, never from a file.
//! - **`credentials.toml` is a non-authoritative index**: id, label, kind, the presence flag and display hints
//!   (provider, "may be sent unencrypted"), so lists and pickers can be drawn without reading the keychain (no access
//!   prompts on listing). It never holds a secret, and the user name and host scope are never index *fields*; the
//!   label is free display text (a remembered password's default label is `user@host`, VAULT_R1 §5). Atomic write,
//!   previous version kept as `.bak`, mode 0600 on Unix, `deny_unknown_fields`.
//!
//! If the index and the record disagree (kind, provider or the unencrypted flag), nothing is released
//! ([`Error::Inconsistent`]).
//!
//! A credential may instead name an external source ([`ExternalRef`]: 1Password, Bitwarden, KeePassXC, VAULT-102).
//! Its record then holds the reference and the scope but no secret, and the index only the provider name. The secret
//! is fetched by [`CredentialStore::release_for_host`] after the scope check, never cached, and a provider failure
//! is an error (there is no other secret to fall back to).
//!
//! A credential whose secret a server rejected (askpass saw a second password prompt, DES-005 B3) can be marked
//! with [`CredentialStore::mark_rejected`]; it is then not auto-released by any connection until it is rotated or
//! the user confirms it ([`CredentialStore::confirm`]). The mark lives in memory only.
//!
//! A credential's scope is either a list of host patterns ([`ScopeKind::Hosts`]) or exactly one VNC identity
//! ([`ScopeKind::Identity`]: the server plus the SSH tunnel it is reached through, if any; grammar in
//! [`valid_identity`]). Only [`CredentialStore::remember_identity`] creates an identity credential and only
//! [`CredentialStore::release_identity`] releases one, after a byte-exact comparison; every host path refuses it. The
//! identity names a bastion and an internal address, so no error, `Debug` output or log line carries it.

use crate::external::{
    self, BitwardenField, ExecIdentity, ExternalRef, FetchHandle, FetchOptions, FetchQueue,
    Problem, ProviderKind, Providers, TrustProblem,
};
use crate::{Error, Result, Secret, SecretStore, check_id};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use zeroize::Zeroizing;

/// What the secret is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// An SSH (or other login) password.
    #[default]
    Password,
    /// The passphrase of a private key file.
    KeyPassphrase,
}

/// What a credential's scope is: host patterns, or exactly one VNC identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScopeKind {
    /// `hosts` holds host patterns (empty = any host).
    #[default]
    Hosts,
    /// `hosts` holds exactly one VNC identity (`vnc[@tunnel host:port]/server host:port`, [`valid_identity`]). Never
    /// empty, never a pattern: a code path that ignores the kind sees one entry that can't equal a host name.
    Identity,
}

/// The full view of a credential: index fields plus the scope read from the keychain record. No secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    /// Stable id, assigned by [`CredentialStore::add`]; also the keychain account name.
    pub id: String,
    pub label: String,
    pub username: Option<String>,
    pub kind: Kind,
    /// Host patterns or a VNC identity ([`Credential::scope_kind`]); only [`CredentialStore::remember_identity`]
    /// creates the identity kind, and [`CredentialStore::update`] never changes it.
    pub scope_kind: ScopeKind,
    /// Host patterns (`*` is the only wildcard, matched ASCII case-insensitively) the secret may be sent to.
    /// Empty = any host (a deliberate, labelled choice in the UI, never the default there). For
    /// [`ScopeKind::Identity`]: exactly the one identity string.
    pub hosts: Vec<String>,
    /// "Confirm with Touch ID before use": enforced by an app-level LocalAuthentication gate (not implemented yet),
    /// not by a keychain access-control list (that needs a signed build, DES-005 B5).
    pub require_presence: bool,
    /// Where the secret lives when it isn't in the keychain record (fetched at release time, never cached).
    pub source: Option<ExternalRef>,
    /// "May be sent unencrypted" (plain FTP, Telnet, serial consoles; VAULT_R1 §5): set only by an explicit user
    /// choice, never by default. Without it the secret is released only over an encrypted, authenticated channel.
    /// Even with it: only to a host named in `hosts` (never an any-host credential) and never to a PROD session.
    pub allow_unencrypted: bool,
}

impl Credential {
    /// A new credential (id assigned by [`CredentialStore::add`]).
    pub fn new(label: &str, kind: Kind) -> Credential {
        Credential {
            id: String::new(),
            label: label.to_string(),
            username: None,
            kind,
            scope_kind: ScopeKind::Hosts,
            hosts: Vec::new(),
            require_presence: false,
            source: None,
            allow_unencrypted: false,
        }
    }

    /// Whether `host` is inside this credential's scope. An empty `hosts` list allows any host. Never true for an
    /// identity credential.
    pub fn allows_host(&self, host: &str) -> bool {
        self.scope_kind == ScopeKind::Hosts && scope_allows(&self.hosts, host)
    }

    /// The VNC identity of an identity credential (`None` for host patterns).
    pub fn identity(&self) -> Option<&str> {
        match (self.scope_kind, self.hosts.as_slice()) {
            (ScopeKind::Identity, [one]) => Some(one),
            _ => None,
        }
    }

    fn index_entry(&self) -> IndexEntry {
        IndexEntry {
            id: self.id.clone(),
            label: self.label.clone(),
            kind: self.kind,
            require_presence: self.require_presence,
            provider: self.source.as_ref().map(ExternalRef::kind),
            unencrypted: self.allow_unencrypted,
        }
    }

    fn validate(&self) -> Result<()> {
        self.index_entry().validate()?;
        if let Some(u) = &self.username
            && !text_ok(u, MAX_USERNAME)
        {
            return Err(Error::Invalid(format!(
                "user name must be 1-{MAX_USERNAME} characters without control characters"
            )));
        }
        if self.scope_kind == ScopeKind::Identity {
            // Never echoes the identity: it names a bastion and an internal address.
            if self.hosts.len() != 1 || !valid_identity(&self.hosts[0]) {
                return Err(Error::Invalid(format!(
                    "a VNC credential is scoped to exactly one server and route (vnc[@host:port]/host:port, lower case, at most {MAX_IDENTITY} bytes)"
                )));
            }
            if self.kind != Kind::Password || self.source.is_some() {
                return Err(Error::Invalid(
                    "a VNC credential is a login password stored in the system keychain".into(),
                ));
            }
            return Ok(());
        }
        if self.hosts.len() > MAX_HOSTS {
            return Err(Error::Invalid(format!("at most {MAX_HOSTS} host patterns")));
        }
        for p in &self.hosts {
            if !valid_pattern(p) {
                // A value with `/` or `@` may be a VNC identity: never echoed.
                return Err(Error::Invalid(if p.contains(['/', '@']) {
                    "a host pattern must be 1-255 characters of letters, digits, . - _ : [ ] % and *".into()
                } else {
                    format!(
                        "host pattern `{}` must be 1-255 characters of letters, digits, . - _ : [ ] % and *",
                        p.escape_debug()
                    )
                }));
            }
        }
        if let Some(src) = &self.source {
            src.validate_syntax()?;
            if self.hosts.is_empty() {
                return Err(Error::Invalid(
                    "a credential from a password manager needs at least one allowed host (\"any host\" is not offered for it)".into(),
                ));
            }
        }
        if self.allow_unencrypted && !self.hosts.iter().any(|h| !h.contains('*')) {
            return Err(Error::Invalid(
                "a credential that may be sent unencrypted needs at least one exact allowed host (no \"any host\", no wildcard-only list)".into(),
            ));
        }
        Ok(())
    }
}

impl std::fmt::Debug for Credential {
    /// Prints `<identity>` instead of a VNC identity (it names a bastion and an internal address).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("Credential");
        d.field("id", &self.id)
            .field("label", &self.label)
            .field("username", &self.username)
            .field("kind", &self.kind)
            .field("scope_kind", &self.scope_kind);
        match self.scope_kind {
            ScopeKind::Hosts => d.field("hosts", &self.hosts),
            ScopeKind::Identity => d.field("hosts", &"<identity>"),
        };
        d.field("require_presence", &self.require_presence)
            .field("source", &self.source)
            .field("allow_unencrypted", &self.allow_unencrypted)
            .finish()
    }
}

/// One row of `credentials.toml`: what lists and pickers show. Not authoritative for anything security-relevant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub require_presence: bool,
    /// Display hint only: the password manager that holds the secret (the reference itself is in the keychain).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    /// Display hint only: "may be sent unencrypted" (the authoritative flag is in the keychain record; a mismatch
    /// releases nothing).
    #[serde(default, skip_serializing_if = "is_false")]
    pub unencrypted: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl IndexEntry {
    fn validate(&self) -> Result<()> {
        check_id(&self.id)?;
        if !text_ok(&self.label, MAX_LABEL) {
            return Err(Error::Invalid(format!(
                "label must be 1-{MAX_LABEL} characters without control characters"
            )));
        }
        Ok(())
    }
}

/// What [`CredentialStore::release_for_host`] and [`CredentialStore::finish_release`] hand out: the user name from
/// the keychain record and the secret.
#[derive(Debug)]
pub struct Release {
    pub username: Option<String>,
    pub secret: Secret,
}

/// Where a released secret goes (VAULT_R1 §5): the host, whether the channel is encrypted and authenticated (SSH,
/// FTPS with a verified certificate, RDP with NLA), whether the session is PROD, and whether the credential must name
/// this host exactly. Every field is explicit on purpose: a new protocol can't inherit "not PROD" by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Destination<'a> {
    pub host: &'a str,
    /// False for plain FTP, Telnet and serial consoles: only a credential with "may be sent unencrypted" that names
    /// the host exactly (no wildcard) is released, and never to PROD.
    pub encrypted: bool,
    /// A PROD session: no any-host credential (an empty list or a pattern of only `*`), no unencrypted channel.
    pub prod: bool,
    /// The credential must list this host exactly, without a wildcard (a jump hop's own credential).
    pub exact_scope: bool,
}

impl<'a> Destination<'a> {
    /// An encrypted, authenticated channel to a non-PROD session (the legacy `release_for_host` destination).
    pub(crate) fn legacy(host: &'a str) -> Destination<'a> {
        Destination {
            host,
            encrypted: true,
            prod: false,
            exact_scope: false,
        }
    }
}

/// Where a VNC credential's secret goes ([`CredentialStore::release_identity`]): the identity of the connection
/// being made (built with [`vnc_identity`]), whether the channel is encrypted and authenticated, and whether the
/// session is PROD. `Debug` prints `<identity>`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct IdentityDestination<'a> {
    pub identity: &'a str,
    /// False for a VNC session without TLS: only a credential with "may be sent unencrypted" is released, never to
    /// PROD.
    pub encrypted: bool,
    pub prod: bool,
}

impl std::fmt::Debug for IdentityDestination<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityDestination")
            .field("identity", &"<identity>")
            .field("encrypted", &self.encrypted)
            .field("prod", &self.prod)
            .finish()
    }
}

/// Longest VNC identity: two 253-byte DNS names, two ports and the punctuation. A longer one is refused, never
/// truncated or hashed.
pub const MAX_IDENTITY: usize = 540;

/// One `host:port` of a VNC identity.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Endpoint<'a> {
    pub host: &'a str,
    pub port: u16,
}

/// A VNC identity taken apart ([`parse_identity`]): the server and, when it is reached through an SSH tunnel, the
/// tunnel's SSH host. No `Debug` (it would print both hosts).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct IdentityParts<'a> {
    pub server: Endpoint<'a>,
    pub via: Option<Endpoint<'a>>,
}

fn identity_host_byte(b: u8) -> bool {
    b.is_ascii_lowercase()
        || b.is_ascii_digit()
        || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']' | b'%')
}

fn parse_endpoint(s: &str) -> Option<Endpoint<'_>> {
    let (host, port) = s.rsplit_once(':')?;
    if host.is_empty()
        || !host.bytes().all(identity_host_byte)
        || port.is_empty()
        || port.len() > 5
        || port.starts_with('0')
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    Some(Endpoint { host, port })
}

/// Takes a VNC identity apart: `identity = "vnc" ["@" endpoint] "/" endpoint`, `endpoint = host ":" port`, host one
/// or more of `a-z 0-9 . - _ : [ ] %` (no upper case, no `*`), port 1-65535 in decimal without a leading zero, at most
/// [`MAX_IDENTITY`] bytes. `None` for anything else. Neither `@` nor `/` can occur in an endpoint, so two different
/// (tunnel, server) pairs never give the same string.
pub fn parse_identity(s: &str) -> Option<IdentityParts<'_>> {
    if s.len() > MAX_IDENTITY {
        return None;
    }
    let rest = s.strip_prefix("vnc")?;
    let (via, server) = if let Some(rest) = rest.strip_prefix('@') {
        let (via, server) = rest.split_once('/')?;
        (Some(parse_endpoint(via)?), server)
    } else {
        (None, rest.strip_prefix('/')?)
    };
    Some(IdentityParts {
        server: parse_endpoint(server)?,
        via,
    })
}

/// Whether `s` is a VNC identity ([`parse_identity`]).
pub fn valid_identity(s: &str) -> bool {
    parse_identity(s).is_some()
}

/// The identity of a VNC connection to `server_host:server_port`, through the SSH tunnel `via` (its SSH host and
/// port) if any. Host names are lower-cased (ASCII); anything that doesn't fit the grammar is refused, never
/// truncated. The error never names the hosts.
pub fn vnc_identity(
    server_host: &str,
    server_port: u16,
    via: Option<(&str, u16)>,
) -> Result<String> {
    let mut s = String::from("vnc");
    if let Some((host, port)) = via {
        s.push_str(&format!("@{}:{port}", host.to_ascii_lowercase()));
    }
    s.push_str(&format!(
        "/{}:{server_port}",
        server_host.to_ascii_lowercase()
    ));
    if valid_identity(&s) {
        Ok(s)
    } else {
        Err(Error::Invalid(format!(
            "this VNC server or tunnel address can't be the scope of a saved password (letters, digits, . - _ : [ ] %, ports 1-65535, at most {MAX_IDENTITY} bytes in all)"
        )))
    }
}

/// What a session that isn't VNC (SSH, FTP, RDP, Telnet) says when its assigned credential is scoped to a VNC server
/// ([`Error::IdentityOnly`]).
pub fn identity_only_text(label: &str) -> String {
    format!("The saved password \"{label}\" belongs to a VNC server and isn't used here.")
}

/// `pattern` names `host` exactly: no wildcard, ASCII case-insensitive.
fn exact_pattern(pattern: &str, host: &str) -> bool {
    !pattern.contains('*') && pattern.eq_ignore_ascii_case(host)
}

/// A pattern that is only wildcards (`*`, `**`): as good as "any host".
fn wildcard_only(pattern: &str) -> bool {
    pattern.bytes().all(|b| b == b'*')
}

/// What "Remember this password" stores ([`CredentialStore::remember`]): a label (default `user@host`), the user
/// name, the one host it belongs to and the explicit "may be sent unencrypted" choice.
#[derive(Debug, Clone, Copy)]
pub struct Remember<'a> {
    pub label: &'a str,
    pub username: Option<&'a str>,
    pub host: &'a str,
    pub allow_unencrypted: bool,
}

/// What "Remember this password" on the VNC sign-in card stores ([`CredentialStore::remember_identity`]): a label,
/// the user name (if the server asked for one), the identity ([`vnc_identity`]) and the explicit "may be sent
/// unencrypted" choice. `Debug` prints `<identity>`.
#[derive(Clone, Copy)]
pub struct RememberIdentity<'a> {
    pub label: &'a str,
    pub username: Option<&'a str>,
    pub identity: &'a str,
    pub allow_unencrypted: bool,
}

impl std::fmt::Debug for RememberIdentity<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RememberIdentity")
            .field("label", &self.label)
            .field("username", &self.username)
            .field("identity", &"<identity>")
            .field("allow_unencrypted", &self.allow_unencrypted)
            .finish()
    }
}

/// The default label of a remembered password: `user@host`, or `user@host:port` off the protocol's default port.
pub fn default_label(username: Option<&str>, host: &str, port: Option<u16>) -> String {
    let mut s = String::new();
    if let Some(u) = username.filter(|u| !u.trim().is_empty()) {
        s.push_str(u.trim());
        s.push('@');
    }
    s.push_str(host.trim());
    if let Some(p) = port {
        s.push_str(&format!(":{p}"));
    }
    s
}

/// A release that passed the cheap, synchronous checks (rejected mark, record, scope, executable identity) and may
/// now be fetched ([`CredentialStore::fetch`]) and finished ([`CredentialStore::finish_release`]).
///
/// Before an external fetch starts, the sign-in card shows [`PendingRelease::card_text`]: provider, reference, user
/// and target host (VAULT-102-R1 F4). The user-initiated connect is the consent; restore and auto-reconnect
/// wait for a key press.
pub struct PendingRelease {
    pub id: String,
    pub label: String,
    /// The host the secret is for (inside the credential's scope). Empty for a VNC credential: its identity is never
    /// handed out.
    pub host: String,
    pub username: Option<String>,
    pub kind: Kind,
    /// Where the secret will be fetched from; `None` = stored in the keychain record.
    pub source: Option<ExternalRef>,
    /// The confirmed executable that will be run for an external source.
    pub executable: Option<ExecIdentity>,
    stored: Option<Secret>,
    generation: u64,
    /// Prepared by [`CredentialStore::prepare_release_identity`]: the identity it was prepared for (`host` is
    /// empty then).
    identity: Option<String>,
    /// The destination's channel, PROD flag and exact-scope demand, for the re-check in
    /// [`CredentialStore::finish_release`].
    encrypted: bool,
    prod: bool,
    exact_scope: bool,
}

impl std::fmt::Debug for PendingRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("PendingRelease");
        d.field("id", &self.id).field("label", &self.label);
        if self.identity.is_some() {
            d.field("host", &"<identity>");
        } else {
            d.field("host", &self.host);
        }
        d.field("username", &self.username)
            .field("kind", &self.kind)
            .field("source", &self.source)
            .field("executable", &self.executable)
            .finish_non_exhaustive()
    }
}

impl PendingRelease {
    pub fn provider(&self) -> Option<ProviderKind> {
        self.source.as_ref().map(ExternalRef::kind)
    }

    /// What the card says before a fetch: "Fetch op://Network/core-sw/password from 1Password for netops@sw1".
    pub fn card_text(&self) -> String {
        if self.identity.is_some() {
            return format!(
                "Use the stored secret of \u{201c}{}\u{201d} for this VNC server",
                self.label
            );
        }
        let target = match &self.username {
            Some(u) => format!("{u}@{}", self.host),
            None => self.host.clone(),
        };
        match &self.source {
            Some(src) => format!(
                "Fetch {} from {} for {target}",
                src.summary(),
                src.kind().name()
            ),
            None => format!(
                "Use the stored secret of \u{201c}{}\u{201d} for {target}",
                self.label
            ),
        }
    }
}

const MAX_LABEL: usize = 128;
const MAX_USERNAME: usize = 256;
const MAX_HOSTS: usize = 64;
const MAX_PATTERN: usize = 255;
/// Largest secret a credential may hold (passwords and passphrases are far smaller; OpenSSH's askpass reader keeps
/// at most 1023 bytes anyway).
pub const MAX_SECRET: usize = 1024;
/// Largest encoded record (secret + scope). Windows Credential Manager blobs are limited to 2560 bytes
/// (`CRED_MAX_CREDENTIAL_BLOB_SIZE`); the same limit applies on every OS so behaviour doesn't differ.
pub const MAX_RECORD: usize = 2560;

fn text_ok(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control)
}

fn valid_pattern(p: &str) -> bool {
    !p.is_empty() && p.len() <= MAX_PATTERN && p.bytes().all(pattern_byte)
}

/// A byte a host pattern may hold. A host string with any other byte (`/`, `@`, a space...) is no host name: no
/// pattern, not even `*` or an any-host list, matches it.
fn pattern_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']' | b'%' | b'*')
}

/// The form of `host` that patterns are matched against: itself when it is ASCII, its ASCII (punycode) form when it
/// is an internationalised name (`bücher.example` → `xn--bcher-kva.example`). `None`, so nothing matches, when that
/// conversion fails or the result has a byte outside the host pattern set (`/`, `@`, a space...). The pattern set is
/// never widened.
fn ascii_host(host: &str) -> Option<std::borrow::Cow<'_, str>> {
    let h: std::borrow::Cow<'_, str> = if host.is_ascii() {
        host.into()
    } else {
        idna::domain_to_ascii(host).ok()?.into()
    };
    h.bytes().all(pattern_byte).then_some(h)
}

fn scope_allows(hosts: &[String], host: &str) -> bool {
    let Some(host) = ascii_host(host) else {
        return false;
    };
    hosts.is_empty() || hosts.iter().any(|p| glob_match(p, &host))
}

fn check_credential_secret(secret: &Secret) -> Result<()> {
    if secret.is_empty() {
        Err(Error::Invalid("the secret is empty".into()))
    } else if secret.len() > MAX_SECRET {
        Err(Error::Invalid(format!(
            "the secret is longer than {MAX_SECRET} bytes"
        )))
    } else {
        Ok(())
    }
}

/// Glob match with `*` (any run of characters, including none and dots) as the only wildcard; ASCII
/// case-insensitive. `*.example.com` matches `a.example.com` and `a.b.example.com` but not `example.com`. False for a
/// host with a byte outside the host pattern set (`vnc/desk.example:5900` is no host, so `*` doesn't match it). A
/// Unicode host is matched in its ASCII (punycode) form; if it has none, nothing matches.
pub fn host_matches(pattern: &str, host: &str) -> bool {
    ascii_host(host).is_some_and(|h| glob_match(pattern, &h))
}

/// [`host_matches`] on a host already in its ASCII form.
fn glob_match(pattern: &str, host: &str) -> bool {
    let p = pattern.as_bytes();
    let h = host.as_bytes();
    // Iterative glob with a single backtrack point: O(len(p) * len(h)) worst case, no recursion.
    let (mut pi, mut hi) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while hi < h.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, hi));
            pi += 1;
        } else if pi < p.len() && p[pi].eq_ignore_ascii_case(&h[hi]) {
            pi += 1;
            hi += 1;
        } else if let Some((sp, sh)) = star {
            pi = sp + 1;
            hi = sh + 1;
            star = Some((sp, sh + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&b| b == b'*')
}

/// The keychain item value: `"MXK" 0x01 | kind u8 | has_user u8 [| u16 len | user] | u16 n | (u16 len | host)* |
/// u32 len | secret`, all integers big-endian, nothing after the secret. Built and parsed in zeroizing buffers.
///
/// Version 2 (`"MXK" 0x02`, only written for credentials with an external source) inserts the source after the hosts:
/// `source u8` (0 none, 1 1Password, 2 Bitwarden, 3 KeePassXC) followed by its fields: 1Password `u16 len | ref`;
/// Bitwarden `u16 len | id | field u8` (0 = password); KeePassXC `u16 len | database path | u16 len | entry path`.
/// With a source, the secret length is 0.
///
/// Version 3 (`"MXK" 0x03`, only written for credentials with a flag set) is version 2 plus `flags u8` right after
/// the source byte(s): bit 0 = "may be sent unencrypted". Other bits must be 0. Older versions read as flags 0.
///
/// Version 4 (`"MXK" 0x04`, only written for VNC identity credentials) is the version 3 layout where the flags byte
/// also carries bit 1 (`0x02`, "identity scope"): flags must be `0x02` or `0x03`, the host list holds exactly one
/// entry (the identity, [`valid_identity`]), the kind is a login password and the source byte is 0. Anything else is
/// malformed. Older builds refuse a version 4 record (unknown format or version) and so never read the identity as a
/// host pattern; host credentials keep being written as versions 1 to 3, byte for byte.
struct Record {
    kind: Kind,
    username: Option<String>,
    scope_kind: ScopeKind,
    hosts: Vec<String>,
    source: Option<ExternalRef>,
    allow_unencrypted: bool,
    secret: Secret,
}

const RECORD_MAGIC: &[u8; 4] = b"MXK\x01";
const RECORD_MAGIC_V2: &[u8; 4] = b"MXK\x02";
const RECORD_MAGIC_V3: &[u8; 4] = b"MXK\x03";
const RECORD_MAGIC_V4: &[u8; 4] = b"MXK\x04";
const FLAG_UNENCRYPTED: u8 = 0x01;
const FLAG_IDENTITY: u8 = 0x02;

fn push_text(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

impl Record {
    fn encode(&self) -> Secret {
        let mut out = Zeroizing::new(Vec::with_capacity(
            64 + self.secret.len() + self.hosts.iter().map(|h| h.len() + 2).sum::<usize>(),
        ));
        let identity = self.scope_kind == ScopeKind::Identity;
        let flags = if self.allow_unencrypted {
            FLAG_UNENCRYPTED
        } else {
            0
        } | if identity { FLAG_IDENTITY } else { 0 };
        let v2_layout = flags != 0 || self.source.is_some();
        out.extend_from_slice(if identity {
            RECORD_MAGIC_V4
        } else if flags != 0 {
            RECORD_MAGIC_V3
        } else if self.source.is_some() {
            RECORD_MAGIC_V2
        } else {
            RECORD_MAGIC
        });
        out.push(match self.kind {
            Kind::Password => 0,
            Kind::KeyPassphrase => 1,
        });
        match &self.username {
            Some(u) => {
                out.push(1);
                out.extend_from_slice(&(u.len() as u16).to_be_bytes());
                out.extend_from_slice(u.as_bytes());
            }
            None => out.push(0),
        }
        out.extend_from_slice(&(self.hosts.len() as u16).to_be_bytes());
        for h in &self.hosts {
            out.extend_from_slice(&(h.len() as u16).to_be_bytes());
            out.extend_from_slice(h.as_bytes());
        }
        if v2_layout && self.source.is_none() {
            out.push(0);
        }
        if let Some(src) = &self.source {
            out.push(src.kind().tag());
            match src {
                ExternalRef::OnePassword { item_ref } => push_text(&mut out, item_ref),
                ExternalRef::Bitwarden { item_id, field } => {
                    push_text(&mut out, item_id);
                    out.push(match field {
                        BitwardenField::Password => 0,
                    });
                }
                ExternalRef::KeePassXc {
                    database_path,
                    entry_path,
                } => {
                    // Validated as UTF-8 before a record is ever built.
                    push_text(&mut out, database_path.to_str().unwrap_or_default());
                    push_text(&mut out, entry_path);
                }
            }
        }
        if flags != 0 {
            out.push(flags);
        }
        out.extend_from_slice(&(self.secret.len() as u32).to_be_bytes());
        out.extend_from_slice(self.secret.expose());
        Secret::from_slice(&out)
    }

    /// [`Record::encode`], refusing records over [`MAX_RECORD`].
    fn encode_checked(&self) -> Result<Secret> {
        let blob = self.encode();
        if blob.len() > MAX_RECORD {
            return Err(Error::Invalid(format!(
                "secret plus host scope is {} bytes; at most {MAX_RECORD} fit in one OS credential",
                blob.len()
            )));
        }
        Ok(blob)
    }

    fn decode(id: &str, blob: &Secret) -> Result<Record> {
        let bad = |what: &str| {
            Error::Backend(format!("keychain record for `{id}` is malformed ({what})"))
        };
        let mut r = Reader(blob.expose());
        let (v2, v3, v4) = match r.take(4).ok_or_else(|| bad("short"))? {
            m if m == RECORD_MAGIC => (false, false, false),
            m if m == RECORD_MAGIC_V2 => (true, false, false),
            m if m == RECORD_MAGIC_V3 => (true, true, false),
            m if m == RECORD_MAGIC_V4 => (true, false, true),
            _ => return Err(bad("unknown format or version")),
        };
        let kind = match r.u8().ok_or_else(|| bad("short"))? {
            0 => Kind::Password,
            1 => Kind::KeyPassphrase,
            _ => return Err(bad("kind")),
        };
        let text = |r: &mut Reader<'_>| -> Result<String> {
            let n = r.u16().ok_or_else(|| bad("short"))? as usize;
            let b = r.take(n).ok_or_else(|| bad("short"))?;
            String::from_utf8(b.to_vec()).map_err(|_| bad("utf-8"))
        };
        let username = match r.u8().ok_or_else(|| bad("short"))? {
            0 => None,
            1 => Some(text(&mut r)?),
            _ => return Err(bad("user flag")),
        };
        let n = r.u16().ok_or_else(|| bad("short"))? as usize;
        if n > MAX_HOSTS {
            return Err(bad("too many hosts"));
        }
        let mut hosts = Vec::with_capacity(n);
        for _ in 0..n {
            hosts.push(text(&mut r)?);
        }
        let source = if v2 {
            match r.u8().ok_or_else(|| bad("short"))? {
                0 => None,
                1 => Some(ExternalRef::OnePassword {
                    item_ref: text(&mut r)?,
                }),
                2 => {
                    let item_id = text(&mut r)?;
                    let field = match r.u8().ok_or_else(|| bad("short"))? {
                        0 => BitwardenField::Password,
                        _ => return Err(bad("bitwarden field")),
                    };
                    Some(ExternalRef::Bitwarden { item_id, field })
                }
                3 => {
                    let database_path = PathBuf::from(text(&mut r)?);
                    let entry_path = text(&mut r)?;
                    Some(ExternalRef::KeePassXc {
                        database_path,
                        entry_path,
                    })
                }
                _ => return Err(bad("source")),
            }
        } else {
            None
        };
        let (allow_unencrypted, scope_kind) = if v3 {
            match r.u8().ok_or_else(|| bad("short"))? {
                FLAG_UNENCRYPTED => (true, ScopeKind::Hosts),
                _ => return Err(bad("flags")),
            }
        } else if v4 {
            match r.u8().ok_or_else(|| bad("short"))? {
                FLAG_IDENTITY => (false, ScopeKind::Identity),
                f if f == FLAG_IDENTITY | FLAG_UNENCRYPTED => (true, ScopeKind::Identity),
                _ => return Err(bad("flags")),
            }
        } else {
            (false, ScopeKind::Hosts)
        };
        if scope_kind == ScopeKind::Identity
            && (hosts.len() != 1 || kind != Kind::Password || source.is_some())
        {
            return Err(bad("identity scope"));
        }
        let len = r.u32().ok_or_else(|| bad("short"))? as usize;
        let len_ok = if source.is_some() {
            len == 0
        } else {
            len > 0 && len <= MAX_SECRET
        };
        if !len_ok {
            return Err(bad("secret length"));
        }
        let secret = Secret::from_slice(r.take(len).ok_or_else(|| bad("short"))?);
        if !r.0.is_empty() {
            return Err(bad("trailing data"));
        }
        let rec = Record {
            kind,
            username,
            scope_kind,
            hosts,
            source,
            allow_unencrypted,
            secret,
        };
        // The record is authoritative, so it gets the same validation as user input (source: syntax only).
        let mut probe = Credential::new("x", rec.kind);
        probe.id = id.to_string();
        probe.username = rec.username.clone();
        probe.scope_kind = rec.scope_kind;
        probe.hosts = rec.hosts.clone();
        probe.source = rec.source.clone();
        probe.allow_unencrypted = rec.allow_unencrypted;
        probe.validate().map_err(|_| bad("invalid scope"))?;
        Ok(rec)
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    version: u32,
    #[serde(default, rename = "credential")]
    credentials: Vec<IndexEntry>,
}

const FILE_VERSION: u32 = 1;
/// Hard caps (bounded everything): the index is small, so these are generous.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CREDENTIALS: usize = 10_000;

/// Named credentials: index in `credentials.toml`, records (scope + secret) in `S`.
pub struct CredentialStore<S: SecretStore> {
    path: PathBuf,
    index: Vec<IndexEntry>,
    secrets: S,
    rejected: HashSet<String>,
    providers: Arc<Providers>,
    queue: OnceLock<Arc<FetchQueue>>,
    /// Which providers' confirmed executables were read from the keychain already.
    trust_loaded: Mutex<[bool; 3]>,
    /// Bumped by every change; a release whose credential changed during the fetch is re-checked.
    generation: u64,
    /// The index file as last read or written here, and the rows it held: a save merges with another MyXterm's
    /// changes since then instead of overwriting them (F-SEC-1).
    disk: myxterm_paths::store::Fingerprint,
    base: Vec<IndexEntry>,
    /// After a refused save: the index file as it is now, taken over once the refused change is rolled back.
    on_disk: Option<(Vec<IndexEntry>, myxterm_paths::store::Fingerprint)>,
}

impl<S: SecretStore> std::fmt::Debug for CredentialStore<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialStore")
            .field("path", &self.path)
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

/// `add` and `add_external` never create a VNC credential: only [`CredentialStore::remember_identity`] does.
fn refuse_identity_kind(c: &Credential) -> Result<()> {
    if c.scope_kind == ScopeKind::Hosts {
        Ok(())
    } else {
        Err(Error::Invalid(
            "a VNC password is saved only by \"Remember this password\" on the VNC sign-in card"
                .into(),
        ))
    }
}

fn new_id() -> Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| Error::Backend(format!("random id: {e}")))?;
    let mut id = String::from("c-");
    for b in bytes {
        id.push_str(&format!("{b:02x}"));
    }
    Ok(id)
}

impl<S: SecretStore> CredentialStore<S> {
    /// Loads the index at `path` (no keychain access); a missing file is an empty store. A damaged file is an error
    /// and is never overwritten.
    pub fn load(path: impl Into<PathBuf>, secrets: S) -> Result<CredentialStore<S>> {
        let path = path.into();
        let bytes =
            myxterm_paths::store::read_for_load(&path).map_err(|e| Error::Io(path.clone(), e))?;
        let index = match &bytes {
            Some(b) => parse_index(&path, b)?,
            None => Vec::new(),
        };
        Ok(CredentialStore {
            path,
            index: index.clone(),
            secrets,
            rejected: HashSet::new(),
            providers: Arc::new(Providers::system()),
            queue: OnceLock::new(),
            trust_loaded: Mutex::new([false; 3]),
            generation: 0,
            disk: myxterm_paths::store::Fingerprint::of(bytes.as_deref()),
            base: index.clone(),
            on_disk: None,
        })
    }

    /// Replaces the external providers (tests, or a policy that pins executables). Default: [`Providers::system`].
    pub fn with_providers(mut self, providers: Arc<Providers>) -> CredentialStore<S> {
        self.providers = providers;
        self.queue = OnceLock::new();
        self.trust_loaded = Mutex::new([false; 3]);
        self
    }

    /// The external providers.
    pub fn providers(&self) -> &Arc<Providers> {
        &self.providers
    }

    /// The per-provider worker queue (started on first use). Clone it into async code; never fetch on the UI thread.
    pub fn fetch_queue(&self) -> Arc<FetchQueue> {
        self.queue
            .get_or_init(|| Arc::new(FetchQueue::new(self.providers.clone())))
            .clone()
    }

    fn trust_lock(&self) -> std::sync::MutexGuard<'_, [bool; 3]> {
        self.trust_loaded.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Loads the confirmed executable identity of `kind` from the keychain (once per store).
    fn sync_trust(&self, kind: ProviderKind) -> Result<()> {
        let i = ProviderKind::ALL
            .iter()
            .position(|k| *k == kind)
            .unwrap_or_default();
        let mut loaded = self.trust_lock();
        if loaded[i] {
            return Ok(());
        }
        let confirmed = match self.secrets.get(kind.trust_item())? {
            Some(blob) => Some(ExecIdentity::decode(blob.expose())?),
            None => None,
        };
        self.providers.get(kind).set_confirmed(confirmed);
        loaded[i] = true;
        Ok(())
    }

    /// The executable `kind` would run, checked against the confirmation in the keychain. `Err(Untrusted)` carries
    /// what to show for (re)confirmation. Runs nothing.
    pub fn provider_status(&self, kind: ProviderKind) -> Result<ExecIdentity> {
        self.sync_trust(kind)?;
        self.providers.get(kind).verify()
    }

    /// The user confirmed `identity` after seeing its path and owner. Stored in the OS keychain (item
    /// `trust.<provider>`; not a secret, but integrity-relevant). Refused if the file changed meanwhile.
    pub fn confirm_provider(&self, identity: &ExecIdentity) -> Result<()> {
        let kind = identity.provider;
        let p = self.providers.get(kind);
        let now = p.identity()?;
        if !now.same_file(identity) {
            return Err(Error::Untrusted(Box::new(external::Untrusted {
                provider: kind,
                problem: TrustProblem::Changed,
                found: Some(now),
                confirmed: Some(identity.clone()),
            })));
        }
        self.secrets
            .set(kind.trust_item(), &Secret::new(now.encode()?))?;
        p.set_confirmed(Some(now));
        let i = ProviderKind::ALL
            .iter()
            .position(|k| *k == kind)
            .unwrap_or_default();
        self.trust_lock()[i] = true;
        Ok(())
    }

    /// Removes the confirmation of `kind` (keychain and memory).
    pub fn forget_provider(&self, kind: ProviderKind) -> Result<()> {
        self.secrets.delete(kind.trust_item())?;
        self.providers.get(kind).set_confirmed(None);
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The index, for lists and pickers. Never touches the keychain.
    pub fn list(&self) -> &[IndexEntry] {
        &self.index
    }

    /// One index row. Never touches the keychain.
    pub fn get(&self, id: &str) -> Option<&IndexEntry> {
        self.index.iter().find(|c| c.id == id)
    }

    pub fn secrets(&self) -> &S {
        &self.secrets
    }

    fn record(&self, id: &str) -> Result<(IndexEntry, Record)> {
        let entry = self
            .get(id)
            .cloned()
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let blob = self
            .secrets
            .get(id)?
            .ok_or_else(|| Error::MissingSecret(id.to_string()))?;
        let rec = Record::decode(id, &blob)?;
        if rec.kind != entry.kind
            || rec.source.as_ref().map(ExternalRef::kind) != entry.provider
            || rec.allow_unencrypted != entry.unencrypted
        {
            return Err(Error::Inconsistent(id.to_string()));
        }
        Ok((entry, rec))
    }

    /// The full credential (index fields plus the scope from the keychain record). Reads the keychain; the secret
    /// is decoded and wiped, never returned.
    pub fn details(&self, id: &str) -> Result<Credential> {
        let (e, rec) = self.record(id)?;
        Ok(Credential {
            id: e.id,
            label: e.label,
            username: rec.username,
            kind: rec.kind,
            scope_kind: rec.scope_kind,
            hosts: rec.hosts,
            require_presence: e.require_presence,
            source: rec.source,
            allow_unencrypted: rec.allow_unencrypted,
        })
    }

    /// Whether credential `id` may be sent to `host`, judged by the scope in the keychain record (never by a file).
    /// Unknown ids and VNC identity credentials are `Ok(false)`.
    pub fn allows_host(&self, id: &str, host: &str) -> Result<bool> {
        if self.get(id).is_none() {
            return Ok(false);
        }
        let (_, rec) = self.record(id)?;
        Ok(rec.scope_kind == ScopeKind::Hosts && scope_allows(&rec.hosts, host))
    }

    /// A stored key passphrase, without a host check (it never leaves the machine). Refused for login passwords,
    /// which are released only for a host ([`CredentialStore::release_for_host`]), and for external sources, which
    /// are never fetched without a scope check (VAULT-102-R1 F19).
    pub fn secret(&self, id: &str) -> Result<Secret> {
        let (_, rec) = self.record(id)?;
        if rec.kind != Kind::KeyPassphrase {
            return Err(Error::Invalid(
                "a login password is released only for a host inside its scope (release_for_host)"
                    .into(),
            ));
        }
        if let Some(src) = &rec.source {
            return Err(Error::Invalid(format!(
                "this passphrase lives in {}; it is fetched only through prepare_release",
                src.kind()
            )));
        }
        Ok(rec.secret)
    }

    /// The user name and stored secret for an automatic release to `host`. Refused when the host is outside the
    /// keychain record's scope, when the credential is marked rejected, or when index and record disagree. An
    /// external source is refused here: it must go through [`CredentialStore::prepare_release`],
    /// [`CredentialStore::fetch`] and [`CredentialStore::finish_release`], so the fetch never runs on the caller's
    /// thread. The caller still enforces `require_presence` (app-level gate) and the askpass prompt checks.
    pub fn release_for_host(&self, id: &str, host: &str) -> Result<Release> {
        let p = self.prepare_release(id, host)?;
        match p.stored {
            Some(secret) if p.source.is_none() => Ok(Release {
                username: p.username,
                secret,
            }),
            _ => Err(Error::Invalid(format!(
                "this secret lives in {}; use prepare_release, fetch and finish_release",
                p.provider()
                    .map_or("a password manager", ProviderKind::name)
            ))),
        }
    }

    /// [`CredentialStore::release_for_host`] for an explicit [`Destination`] (new code always uses this): also refuses an unencrypted channel
    /// unless the record carries "may be sent unencrypted" and names the host, any unencrypted channel to a PROD
    /// session, and an any-host credential to a PROD session (VAULT_R1 §5).
    pub fn release_to(&self, id: &str, to: &Destination<'_>) -> Result<Release> {
        let p = self.prepare_release_to(id, to)?;
        match p.stored {
            Some(secret) if p.source.is_none() => Ok(Release {
                username: p.username,
                secret,
            }),
            _ => Err(Error::Invalid(format!(
                "this secret lives in {}; use prepare_release, fetch and finish_release",
                p.provider()
                    .map_or("a password manager", ProviderKind::name)
            ))),
        }
    }

    /// Step 1 of a release, synchronous and cheap: rejected mark, keychain record, scope, and for an external source
    /// the confirmed executable (nothing is run). The result says what the consent card shows. The destination is an
    /// encrypted channel to a non-PROD session; see [`CredentialStore::prepare_release_to`] for the others.
    pub fn prepare_release(&self, id: &str, host: &str) -> Result<PendingRelease> {
        self.prepare_release_to(id, &Destination::legacy(host))
    }

    /// [`CredentialStore::prepare_release`] for an explicit [`Destination`] (channel encryption, PROD).
    pub fn prepare_release_to(&self, id: &str, to: &Destination<'_>) -> Result<PendingRelease> {
        let host = to.host;
        let (entry, rec) = self.record(id)?;
        // A VNC credential never goes to a host, whatever its patterns would say. Checked before the rejected mark,
        // so a host protocol never sees "rejected" for it (and never offers to update it with its own password).
        if rec.scope_kind != ScopeKind::Hosts {
            return Err(Error::IdentityOnly { id: id.to_string() });
        }
        if self.rejected.contains(id) {
            return Err(Error::Rejected(id.to_string()));
        }
        if !scope_allows(&rec.hosts, host) {
            return Err(Error::HostNotAllowed {
                id: id.to_string(),
                // A string that is no host name (a VNC identity passed by mistake) is not repeated.
                host: if ascii_host(host).is_some() {
                    host.to_string()
                } else {
                    "(not a host name)".to_string()
                },
            });
        }
        // Past `scope_allows`, so the host has an ASCII form; exactness is judged on it too.
        let ascii = ascii_host(host).unwrap_or_default();
        let exact = rec.hosts.iter().any(|p| exact_pattern(p, &ascii));
        if to.prod
            && !rec
                .hosts
                .iter()
                .any(|p| !wildcard_only(p) && glob_match(p, &ascii))
        {
            return Err(Error::AnyHostToProd(id.to_string()));
        }
        if !to.encrypted && (to.prod || !rec.allow_unencrypted || !exact) {
            return Err(Error::Unencrypted {
                id: id.to_string(),
                prod: to.prod,
            });
        }
        if to.exact_scope && !exact {
            return Err(Error::ScopeNotExact {
                id: id.to_string(),
                host: host.to_string(),
            });
        }
        let executable = match &rec.source {
            Some(src) => {
                if !external::SUPPORTED {
                    return Err(Error::Provider {
                        provider: src.kind(),
                        problem: Problem::UnsupportedOs,
                        cli_text: external::CliText::None,
                    });
                }
                Some(self.provider_status(src.kind())?)
            }
            None => None,
        };
        Ok(PendingRelease {
            id: id.to_string(),
            label: entry.label,
            host: host.to_string(),
            username: rec.username,
            kind: rec.kind,
            stored: rec.source.is_none().then_some(rec.secret),
            source: rec.source,
            executable,
            generation: self.generation,
            identity: None,
            encrypted: to.encrypted,
            prod: to.prod,
            exact_scope: to.exact_scope,
        })
    }

    /// The user name and stored secret of VNC credential `id` for the connection `to`. Released only when the
    /// keychain record is an identity record whose identity equals `to.identity` byte for byte (no glob, no case
    /// folding), the credential isn't marked rejected, index and record agree, and an unencrypted channel has the
    /// record's "may be sent unencrypted" and isn't PROD. Everything else is refused; the errors never name the hosts.
    pub fn release_identity(&self, id: &str, to: &IdentityDestination<'_>) -> Result<Release> {
        let p = self.prepare_release_identity(id, to)?;
        match p.stored {
            Some(secret) => Ok(Release {
                username: p.username,
                secret,
            }),
            None => Err(Error::MissingSecret(p.id)),
        }
    }

    /// [`CredentialStore::release_identity`] as step 1 of a release ([`CredentialStore::prepare_release`]): the same
    /// checks, nothing handed out yet.
    pub fn prepare_release_identity(
        &self,
        id: &str,
        to: &IdentityDestination<'_>,
    ) -> Result<PendingRelease> {
        if self.rejected.contains(id) {
            return Err(Error::Rejected(id.to_string()));
        }
        let (entry, rec) = self.record(id)?;
        let same = rec.scope_kind == ScopeKind::Identity
            && matches!(rec.hosts.as_slice(), [one] if one.as_bytes() == to.identity.as_bytes());
        if !same || rec.source.is_some() {
            return Err(Error::NotThisIdentity { id: id.to_string() });
        }
        if !to.encrypted && (to.prod || !rec.allow_unencrypted) {
            return Err(Error::Unencrypted {
                id: id.to_string(),
                prod: to.prod,
            });
        }
        Ok(PendingRelease {
            id: id.to_string(),
            label: entry.label,
            host: String::new(),
            username: rec.username,
            kind: rec.kind,
            stored: Some(rec.secret),
            source: None,
            executable: None,
            generation: self.generation,
            identity: Some(to.identity.to_string()),
            encrypted: to.encrypted,
            prod: to.prod,
            exact_scope: false,
        })
    }

    /// Step 2: the secret. A stored one is ready at once; an external one is queued on its provider's worker thread
    /// (never the caller's thread). Await the handle, or `wait` on a non-UI thread; dropping it cancels.
    pub fn fetch(&self, pending: &PendingRelease, opts: FetchOptions) -> FetchHandle {
        match (&pending.source, &pending.stored) {
            (Some(src), _) => self.fetch_queue().fetch(src.clone(), opts),
            (None, Some(s)) => FetchHandle::done(
                ProviderKind::OnePassword,
                Ok(Secret::from_slice(s.expose())),
            ),
            (None, None) => FetchHandle::done(
                ProviderKind::OnePassword,
                Err(Error::MissingSecret(pending.id.clone())),
            ),
        }
    }

    /// Step 3: checks the fetched value like a stored secret and, if the store changed during the fetch, that the
    /// credential still has the same scope, source and user name. Only then is the secret handed out.
    pub fn finish_release(&self, pending: PendingRelease, secret: Secret) -> Result<Release> {
        if pending.generation != self.generation {
            // The same destination as at prepare time: a credential changed meanwhile (e.g. "Stop allowing
            // unencrypted") is judged by the channel it would actually go over.
            let again = match &pending.identity {
                Some(identity) => self.prepare_release_identity(
                    &pending.id,
                    &IdentityDestination {
                        identity,
                        encrypted: pending.encrypted,
                        prod: pending.prod,
                    },
                )?,
                None => self.prepare_release_to(
                    &pending.id,
                    &Destination {
                        host: &pending.host,
                        encrypted: pending.encrypted,
                        prod: pending.prod,
                        exact_scope: pending.exact_scope,
                    },
                )?,
            };
            if again.source != pending.source || again.username != pending.username {
                return Err(Error::Inconsistent(pending.id));
            }
        }
        if let Some(src) = &pending.source {
            check_credential_secret(&secret).map_err(|_| Error::Provider {
                provider: src.kind(),
                problem: if secret.is_empty() {
                    Problem::Empty
                } else {
                    Problem::TooLong
                },
                cli_text: external::CliText::None,
            })?;
        }
        Ok(Release {
            username: pending.username,
            secret,
        })
    }

    /// Marks the stored secret as rejected by a server (askpass `Event::Rejected`): no automatic release until
    /// [`CredentialStore::rotate`] or [`CredentialStore::confirm`]. In memory only.
    pub fn mark_rejected(&mut self, id: &str) {
        self.generation += 1;
        if self.get(id).is_some() {
            self.rejected.insert(id.to_string());
        }
    }

    pub fn is_rejected(&self, id: &str) -> bool {
        self.rejected.contains(id)
    }

    /// The user confirmed a rejected credential again (a deliberate act in the UI).
    pub fn confirm(&mut self, id: &str) {
        self.generation += 1;
        self.rejected.remove(id);
    }

    /// "Remember this password" (VAULT_R1 §5): a new named credential scoped to exactly `r.host`, holding `secret`.
    /// Call it only after the protocol reported a successful sign-in with this secret. Refuses a host that is not
    /// one exact name (a `*` would widen the scope) and never creates an any-host credential. Returns the new id.
    pub fn remember(&mut self, r: &Remember<'_>, secret: &Secret) -> Result<String> {
        let host = r.host.trim();
        if host.is_empty() || host.contains('*') || !valid_pattern(host) {
            // Only a pattern is echoed: anything else (`/`, `@`: a VNC identity) may name an internal address.
            return Err(Error::Invalid(if valid_pattern(host) {
                format!(
                    "`{}` isn't one exact host name, so it can't be the scope of a remembered password",
                    host.escape_debug()
                )
            } else {
                "that isn't one exact host name, so it can't be the scope of a remembered password"
                    .into()
            }));
        }
        let label: String = r
            .label
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_LABEL)
            .collect();
        let mut c = Credential::new(label.trim(), Kind::Password);
        c.username = r
            .username
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(str::to_string);
        c.hosts = vec![host.to_string()];
        c.allow_unencrypted = r.allow_unencrypted;
        self.add(c, secret)
    }

    /// "Remember this password" on the VNC sign-in card: a new login password scoped to exactly `r.identity` (the
    /// server plus the SSH tunnel, [`vnc_identity`]), holding `secret`. Call it only after the server accepted this
    /// secret. The only way to create an identity credential; it is released only by
    /// [`CredentialStore::release_identity`]. Returns the new id.
    pub fn remember_identity(
        &mut self,
        r: &RememberIdentity<'_>,
        secret: &Secret,
    ) -> Result<String> {
        if !valid_identity(r.identity) {
            return Err(Error::Invalid(format!(
                "this VNC server or tunnel address can't be the scope of a saved password (vnc[@host:port]/host:port, lower case, at most {MAX_IDENTITY} bytes)"
            )));
        }
        check_credential_secret(secret)?;
        let label: String = r
            .label
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_LABEL)
            .collect();
        let mut c = Credential::new(label.trim(), Kind::Password);
        c.username = r
            .username
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(str::to_string);
        c.scope_kind = ScopeKind::Identity;
        c.hosts = vec![r.identity.to_string()];
        c.allow_unencrypted = r.allow_unencrypted;
        self.insert(c, Secret::from_slice(secret.expose()))
    }

    /// Adds a credential (a fresh id is assigned). The keychain record is written first; if that fails, nothing is
    /// saved. If saving the index then fails, the keychain item is deleted again.
    pub fn add(&mut self, credential: Credential, secret: &Secret) -> Result<String> {
        refuse_identity_kind(&credential)?;
        if credential.source.is_some() {
            return Err(Error::Invalid(
                "this credential's secret lives in a password manager; use add_external".into(),
            ));
        }
        check_credential_secret(secret)?;
        self.insert(credential, Secret::from_slice(secret.expose()))
    }

    /// Adds a credential whose secret lives in an external password manager (`credential.source` must be set and
    /// valid; a KeePassXC database must exist). Nothing is fetched: use the provider's Test first.
    pub fn add_external(&mut self, credential: Credential) -> Result<String> {
        refuse_identity_kind(&credential)?;
        let Some(src) = &credential.source else {
            return Err(Error::Invalid("no external source given".into()));
        };
        if !external::SUPPORTED {
            return Err(Error::Provider {
                provider: src.kind(),
                problem: Problem::UnsupportedOs,
                cli_text: external::CliText::None,
            });
        }
        src.validate()?;
        self.insert(credential, Secret::new(Vec::new()))
    }

    fn insert(&mut self, mut credential: Credential, secret: Secret) -> Result<String> {
        self.generation += 1;
        if self.index.len() >= MAX_CREDENTIALS {
            return Err(Error::Invalid(format!(
                "at most {MAX_CREDENTIALS} credentials"
            )));
        }
        let mut id = new_id()?;
        while self.get(&id).is_some() {
            id = new_id()?;
        }
        credential.id = id.clone();
        credential.validate()?;
        let rec = Record {
            kind: credential.kind,
            username: credential.username.clone(),
            scope_kind: credential.scope_kind,
            hosts: credential.hosts.clone(),
            source: credential.source.clone(),
            allow_unencrypted: credential.allow_unencrypted,
            secret,
        };
        self.secrets.set(&id, &rec.encode_checked()?)?;
        self.index.push(credential.index_entry());
        if let Err(e) = self.save() {
            self.index.pop();
            let _ = self.secrets.delete(&id);
            self.adopt_disk();
            return Err(e);
        }
        Ok(id)
    }

    /// Replaces the secret of credential `id`, keeping its scope (every session referencing it uses the new one on
    /// next connect). Clears a rejected mark.
    pub fn rotate(&mut self, id: &str, secret: &Secret) -> Result<()> {
        self.generation += 1;
        check_credential_secret(secret)?;
        let (_, mut rec) = self.record(id)?;
        if let Some(src) = &rec.source {
            return Err(Error::Invalid(format!(
                "this secret lives in {}; change it there",
                src.kind()
            )));
        }
        rec.secret = Secret::from_slice(secret.expose());
        self.secrets.set(id, &rec.encode_checked()?)?;
        self.rejected.remove(id);
        Ok(())
    }

    /// "Update the saved password" on the VNC sign-in card: replaces the secret of VNC credential `id` in place, only
    /// when its keychain record is an identity record whose identity equals `identity` byte for byte (the comparison
    /// [`CredentialStore::release_identity`] makes), a keychain-stored login password. Same id, so every session using
    /// it gets the new password; the rejected mark goes with the old secret. `encrypted` and `prod` describe the
    /// channel the new password was typed for, as for a release: a password the vault wouldn't release there
    /// (unencrypted, and the credential lacks "may be sent unencrypted" or the session is PROD) isn't written there
    /// either ([`Error::Unencrypted`]). Anything else is refused and nothing is written; the errors never name the
    /// hosts.
    pub fn rotate_identity(
        &mut self,
        id: &str,
        identity: &str,
        secret: &Secret,
        encrypted: bool,
        prod: bool,
    ) -> Result<()> {
        let (_, rec) = self.record(id)?;
        let same = rec.scope_kind == ScopeKind::Identity
            && matches!(rec.hosts.as_slice(), [one] if one.as_bytes() == identity.as_bytes());
        if !same || rec.source.is_some() || rec.kind != Kind::Password {
            return Err(Error::NotThisIdentity { id: id.to_string() });
        }
        if !encrypted && (prod || !rec.allow_unencrypted) {
            return Err(Error::Unencrypted {
                id: id.to_string(),
                prod,
            });
        }
        self.rotate(id, secret)
    }

    /// Renames (index only; the keychain is not touched).
    pub fn rename(&mut self, id: &str, label: &str) -> Result<()> {
        self.generation += 1;
        let pos = self
            .index
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        let mut entry = self.index[pos].clone();
        entry.label = label.to_string();
        entry.validate()?;
        let old = std::mem::replace(&mut self.index[pos], entry);
        if let Err(e) = self.save() {
            self.index[pos] = old;
            self.adopt_disk();
            return Err(e);
        }
        Ok(())
    }

    /// Replaces the metadata of credential `id` (the id itself and the secret are kept): label, kind and presence go
    /// to the index, user name and hosts (and kind) to the keychain record. If saving the index fails, the previous
    /// keychain record is restored (best effort).
    ///
    /// The scope kind never changes here. For a VNC credential the identity, the kind and the source can't change
    /// either, and "may be sent unencrypted" can be turned off but not on (that happens only on the VNC sign-in card).
    pub fn update(&mut self, id: &str, mut credential: Credential) -> Result<()> {
        self.generation += 1;
        let pos = self
            .index
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        credential.id = id.to_string();
        credential.validate()?;
        let (_, old_rec) = self.record(id)?;
        if credential.scope_kind != old_rec.scope_kind {
            return Err(Error::Invalid(
                "a credential's scope can't change between host patterns and a VNC server; create a new one".into(),
            ));
        }
        if old_rec.scope_kind == ScopeKind::Identity {
            if credential.hosts != old_rec.hosts
                || credential.kind != old_rec.kind
                || credential.source != old_rec.source
            {
                return Err(Error::Invalid(
                    "the VNC server, route, type and storage of this password can't be changed here; sign in to the other server and tick Remember".into(),
                ));
            }
            if credential.allow_unencrypted && !old_rec.allow_unencrypted {
                return Err(Error::Invalid(
                    "\"May be sent unencrypted\" is turned on for a VNC password only on the VNC sign-in card".into(),
                ));
            }
        }
        let secret = match (&old_rec.source, &credential.source) {
            (_, Some(src)) => {
                src.validate()?;
                Secret::new(Vec::new())
            }
            (None, None) => Secret::from_slice(old_rec.secret.expose()),
            (Some(_), None) => {
                return Err(Error::Invalid(
                    "this credential has no stored secret; create a new credential to keep the secret in the keychain".into(),
                ));
            }
        };
        let new_rec = Record {
            kind: credential.kind,
            username: credential.username.clone(),
            scope_kind: credential.scope_kind,
            hosts: credential.hosts.clone(),
            source: credential.source.clone(),
            allow_unencrypted: credential.allow_unencrypted,
            secret,
        };
        self.secrets.set(id, &new_rec.encode_checked()?)?;
        let old = std::mem::replace(&mut self.index[pos], credential.index_entry());
        if let Err(e) = self.save() {
            self.index[pos] = old;
            let _ = self.secrets.set(id, &old_rec.encode());
            self.adopt_disk();
            return Err(e);
        }
        Ok(())
    }

    /// Deletes the credential and its keychain item. The item goes first: if the keychain refuses, nothing changes.
    /// Returns `false` for an unknown id.
    pub fn delete(&mut self, id: &str) -> Result<bool> {
        self.generation += 1;
        let Some(pos) = self.index.iter().position(|c| c.id == id) else {
            return Ok(false);
        };
        // The index first (Group B R1 H3): a save refused because another window changed this credential must not
        // have destroyed its secret already.
        let old = self.index.remove(pos);
        if let Err(e) = self.save() {
            self.index.insert(pos.min(self.index.len()), old);
            self.adopt_disk();
            return Err(e);
        }
        if let Err(e) = self.secrets.delete(id) {
            // The keychain refused: the row comes back, so nothing changed (best effort if this save fails too).
            let at = pos.min(self.index.len());
            self.index.insert(at, old);
            let _ = self.save();
            return Err(e);
        }
        self.rejected.remove(id);
        Ok(true)
    }

    /// Atomic, durable write (`myxterm_paths::store`: unique 0600 temp file, fsync, rename, folder fsync; the previous
    /// file is kept as `.bak`). If another MyXterm changed the index since it was read or written here, both are
    /// merged by credential id (this store then holds the merged rows); the same credential changed on both sides is
    /// refused and nothing is written.
    pub fn save(&mut self) -> Result<()> {
        let path = self.path.clone();
        let mut merged = None;
        let mut clash = None;
        let disk = myxterm_paths::store::save_checked(&self.path, self.disk, true, |on_disk| {
            use myxterm_paths::store::OnDisk;
            let index = match on_disk {
                OnDisk::Unchanged | OnDisk::Changed(None) => self.index.clone(),
                OnDisk::Changed(Some(b)) => {
                    let theirs = parse_index(&path, &b).map_err(|e| {
                        Error::Invalid(format!(
                            "the credentials index was changed outside this window and can't be read now ({e}); nothing was saved"
                        ))
                    })?;
                    let fp = myxterm_paths::store::Fingerprint::of(Some(&b));
                    myxterm_paths::store::merge_keyed(&self.base, &self.index, &theirs, |c| {
                        c.id.as_str()
                    })
                    .map_err(|_| {
                        clash = Some((theirs.clone(), fp));
                        Error::Invalid(
                            "this credential was also changed in another MyXterm window at the same time; that version was kept and nothing was saved here"
                                .into(),
                        )
                    })?
                }
            };
            let file = File {
                version: FILE_VERSION,
                credentials: index.clone(),
            };
            let text = toml::to_string_pretty(&file)
                .map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            merged = Some(index);
            let header = "# MyXterm credentials index. Not authoritative: secrets, user names and host scopes are kept in the OS keychain; labels are display text only.\n\n";
            Ok(format!("{header}{text}").into_bytes())
        })
        .map_err(|e| match e {
            Error::Io(_, e) => Error::Io(path.clone(), e),
            e => e,
        });
        let disk = match disk {
            Ok(d) => d,
            Err(e) => {
                self.on_disk = clash;
                return Err(e);
            }
        };
        let index = merged.unwrap_or_default();
        self.index = index.clone();
        self.base = index;
        self.disk = disk;
        Ok(())
    }
}

impl<S: SecretStore> CredentialStore<S> {
    /// After a refused save and its rollback: takes over the index file as it is now.
    fn adopt_disk(&mut self) {
        if let Some((index, disk)) = self.on_disk.take() {
            self.base = index.clone();
            self.index = index;
            self.disk = disk;
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(PathBuf::new(), e)
    }
}

/// Parses and checks an index file (size cap, version, row count, every row valid, ids unique).
fn parse_index(path: &Path, bytes: &[u8]) -> Result<Vec<IndexEntry>> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(Error::Parse(
            path.to_path_buf(),
            format!("file is larger than {MAX_FILE_BYTES} bytes"),
        ));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
    let file: File =
        toml::from_str(text).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
    if file.version > FILE_VERSION {
        return Err(Error::Parse(
            path.to_path_buf(),
            format!(
                "file version {} is newer than this MyXterm supports ({FILE_VERSION})",
                file.version
            ),
        ));
    }
    if file.credentials.len() > MAX_CREDENTIALS {
        return Err(Error::Parse(
            path.to_path_buf(),
            format!("more than {MAX_CREDENTIALS} credentials"),
        ));
    }
    let mut seen = HashSet::new();
    for c in &file.credentials {
        c.validate()
            .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
        if !seen.insert(c.id.as_str()) {
            return Err(Error::Parse(
                path.to_path_buf(),
                format!("duplicate credential id `{}`", c.id),
            ));
        }
    }
    Ok(file.credentials)
}

#[cfg(test)]
mod tests {
    // The password-manager tests run on Unix only (sources are refused on Windows), so some of their helpers are
    // unused in a Windows build.
    #![cfg_attr(windows, allow(unused_imports, dead_code))]
    use super::*;
    use crate::MemoryStore;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn tmp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("myxterm-vault-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("credentials.toml")
    }

    fn sample() -> Credential {
        let mut c = Credential::new("Lab admin", Kind::Password);
        c.username = Some("labadmin".into());
        c.hosts = vec!["*.lab.example".into(), "10.0.0.*".into()];
        c.require_presence = true;
        c
    }

    /// A store that counts reads and can fail writes (keychain locked / access denied).
    #[derive(Default)]
    struct TestStore {
        fail_set: AtomicBool,
        gets: AtomicUsize,
        inner: MemoryStore,
    }

    impl SecretStore for TestStore {
        fn get(&self, id: &str) -> Result<Option<Secret>> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            self.inner.get(id)
        }
        fn set(&self, id: &str, secret: &Secret) -> Result<()> {
            if self.fail_set.load(Ordering::SeqCst) {
                Err(Error::Backend("keychain locked".into()))
            } else {
                self.inner.set(id, secret)
            }
        }
        fn delete(&self, id: &str) -> Result<bool> {
            self.inner.delete(id)
        }
    }

    #[test]
    fn round_trip_index_in_file_scope_in_keychain() {
        let p = tmp("roundtrip");
        let store = TestStore::default();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        assert!(s.list().is_empty());
        let id = s
            .add(sample(), &Secret::from_slice(b"s3cr3t-value-123"))
            .expect("add");
        let id2 = s
            .add(
                Credential::new("Deploy key", Kind::KeyPassphrase),
                &Secret::from_slice(b"passphrase-xyz"),
            )
            .expect("add 2");

        // Reload + list never touches the keychain.
        store.gets.store(0, Ordering::SeqCst);
        let s2 = CredentialStore::load(&p, &store).expect("reload");
        assert_eq!(s2.list().len(), 2);
        let e = s2.get(&id).expect("present");
        assert_eq!(e.label, "Lab admin");
        assert_eq!(e.kind, Kind::Password);
        assert!(e.require_presence);
        assert_eq!(s2.get(&id2).expect("present").kind, Kind::KeyPassphrase);
        assert_eq!(
            store.gets.load(Ordering::SeqCst),
            0,
            "listing read the keychain"
        );

        let c = s2.details(&id).expect("details");
        assert_eq!(c.username.as_deref(), Some("labadmin"));
        assert_eq!(c.hosts, vec!["*.lab.example", "10.0.0.*"]);
        assert!(c.require_presence);
        assert_eq!(
            s2.release_for_host(&id, "x.lab.example")
                .expect("secret")
                .secret
                .expose(),
            b"s3cr3t-value-123"
        );

        // The file holds the index only: no secret, user name or host.
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.starts_with("# MyXterm credentials index"));
        for needle in [
            "s3cr3t-value-123",
            "passphrase-xyz",
            "labadmin",
            "lab.example",
            "10.0.0",
        ] {
            assert!(!text.contains(needle), "{needle} leaked into the index");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn scope_fields_in_the_file_are_rejected_not_trusted() {
        let p = tmp("forged");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        for forged in [
            "[[credential]]\nid = \"c-1\"\nlabel = \"x\"\nhosts = [\"*\"]\n",
            "[[credential]]\nid = \"c-1\"\nlabel = \"x\"\nusername = \"root\"\n",
            "[[credential]]\nid = \"c-1\"\nlabel = \"x\"\npassword = \"oops\"\n",
        ] {
            std::fs::write(&p, forged).expect("write");
            assert!(matches!(
                CredentialStore::load(&p, MemoryStore::new()),
                Err(Error::Parse(..))
            ));
            assert_eq!(std::fs::read_to_string(&p).expect("read"), forged);
        }
    }

    #[test]
    fn damaged_and_duplicate_files_are_errors() {
        let p = tmp("damaged");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, "not [valid").expect("write");
        assert!(matches!(
            CredentialStore::load(&p, MemoryStore::new()),
            Err(Error::Parse(..))
        ));
        let dup = "[[credential]]\nid = \"c-1\"\nlabel = \"a\"\n[[credential]]\nid = \"c-1\"\nlabel = \"b\"\n";
        std::fs::write(&p, dup).expect("write");
        assert!(matches!(
            CredentialStore::load(&p, MemoryStore::new()),
            Err(Error::Parse(..))
        ));
    }

    #[test]
    fn index_and_record_disagreeing_releases_nothing() {
        let p = tmp("inconsistent");
        let store = MemoryStore::new();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        // Someone edits the index's kind.
        let text = std::fs::read_to_string(&p).expect("read");
        std::fs::write(
            &p,
            text.replace("kind = \"password\"", "kind = \"key_passphrase\""),
        )
        .expect("write");
        let s2 = CredentialStore::load(&p, &store).expect("reload");
        assert!(matches!(
            s2.release_for_host(&id, "fw1.lab.example"),
            Err(Error::Inconsistent(_))
        ));
        // A garbage keychain value is an error, never a release.
        store
            .set(&id, &Secret::from_slice(b"garbage"))
            .expect("set");
        assert!(matches!(
            s.release_for_host(&id, "fw1.lab.example"),
            Err(Error::Backend(_))
        ));
    }

    #[test]
    fn failed_secret_write_leaves_no_metadata() {
        let p = tmp("rollback");
        let store = TestStore::default();
        store.fail_set.store(true, Ordering::SeqCst);
        let mut s = CredentialStore::load(&p, &store).expect("load");
        assert!(matches!(
            s.add(sample(), &Secret::from_slice(b"pw")),
            Err(Error::Backend(_))
        ));
        assert!(s.list().is_empty());
        assert!(!p.exists(), "no index file may be written");

        // A failing rotate keeps the old secret.
        store.fail_set.store(false, Ordering::SeqCst);
        let id = s.add(sample(), &Secret::from_slice(b"old")).expect("add");
        store.fail_set.store(true, Ordering::SeqCst);
        assert!(s.rotate(&id, &Secret::from_slice(b"new")).is_err());
        assert_eq!(
            s.release_for_host(&id, "x.lab.example")
                .expect("secret")
                .secret
                .expose(),
            b"old"
        );
    }

    #[test]
    fn failed_index_save_removes_the_secret_again() {
        let p = tmp("savefail");
        // Make the parent "directory" a file so save fails.
        let parent = p.parent().expect("parent").to_path_buf();
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        std::fs::create_dir_all(parent.parent().expect("grandparent")).expect("mkdir");
        std::fs::write(&parent, "not a dir").expect("write");
        assert!(matches!(
            s.add(sample(), &Secret::from_slice(b"pw")),
            Err(Error::Io(..))
        ));
        assert!(s.list().is_empty());
        assert!(
            s.secrets().is_empty(),
            "the keychain item must be rolled back"
        );
        let _ = std::fs::remove_file(&parent);
    }

    /// F-SEC-1: two MyXterm windows on one index: the other window's credential survives a save here, and renaming
    /// the same credential in both is refused, not overwritten.
    #[test]
    fn two_windows_merge_the_index_and_a_clash_is_refused() {
        let p = tmp("two-windows");
        // One keychain, as for two processes of one user.
        let keychain = Arc::new(MemoryStore::new());
        let mut a = CredentialStore::load(&p, keychain.clone()).expect("load");
        let id = a.add(sample(), &Secret::from_slice(b"one")).expect("add");
        let mut b = CredentialStore::load(&p, keychain.clone()).expect("second window");
        let other = a
            .add(sample(), &Secret::from_slice(b"two"))
            .expect("a adds");
        b.rename(&id, "Renamed in B")
            .expect("b renames, merging a's row");
        assert!(b.get(&other).is_some());
        let disk = CredentialStore::load(&p, MemoryStore::new()).expect("reload");
        assert_eq!(disk.list().len(), 2);
        assert_eq!(disk.get(&id).unwrap().label, "Renamed in B");
        a.rename(&other, "Renamed in A").expect("a, unrelated row");
        b.rename(&other, "Clash in B")
            .expect_err("same row in both");
        let disk = CredentialStore::load(&p, MemoryStore::new()).expect("reload");
        assert_eq!(disk.get(&other).unwrap().label, "Renamed in A");
        assert_eq!(disk.get(&id).unwrap().label, "Renamed in B");
        // B now shows A's label. A renames `id` again; B deleting it is refused and its secret is still there.
        assert_eq!(b.get(&other).unwrap().label, "Renamed in A");
        a.rename(&id, "Renamed in A too").expect("a");
        b.delete(&id)
            .expect_err("delete of a row changed in the other window");
        assert!(
            b.secrets.get(&id).expect("keychain").is_some(),
            "the secret survived the refused delete"
        );
        assert_eq!(b.get(&id).unwrap().label, "Renamed in A too");
    }

    #[test]
    fn rotate_rename_update_delete() {
        let p = tmp("crud");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"one")).expect("add");
        s.rotate(&id, &Secret::from_slice(b"two")).expect("rotate");
        assert_eq!(
            s.release_for_host(&id, "x.lab.example")
                .expect("secret")
                .secret
                .expose(),
            b"two"
        );
        assert_eq!(
            s.details(&id).expect("details").hosts.len(),
            2,
            "rotate keeps the scope"
        );

        s.rename(&id, "Lab admin (new)").expect("rename");
        let mut c = s.details(&id).expect("details");
        c.hosts = vec!["core-*.dc1".into()];
        c.username = Some("ops".into());
        c.id = "ignored".into();
        s.update(&id, c).expect("update");
        let c = s.details(&id).expect("same id kept");
        assert_eq!(c.label, "Lab admin (new)");
        assert_eq!(c.hosts, vec!["core-*.dc1"]);
        assert_eq!(c.username.as_deref(), Some("ops"));
        assert_eq!(
            s.release_for_host(&id, "core-1.dc1")
                .expect("secret")
                .secret
                .expose(),
            b"two",
            "update keeps the secret"
        );
        assert_eq!(
            CredentialStore::load(&p, MemoryStore::new())
                .expect("reload")
                .get(&id)
                .expect("row")
                .label,
            "Lab admin (new)"
        );

        assert!(matches!(s.rename(&id, "  "), Err(Error::Invalid(_))));
        assert!(matches!(s.rename(&id, "a\nb"), Err(Error::Invalid(_))));
        assert!(matches!(
            s.rotate("c-missing", &Secret::from_slice(b"x")),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            s.rotate(&id, &Secret::new(Vec::new())),
            Err(Error::Invalid(_))
        ));

        assert!(s.delete(&id).expect("delete"));
        assert!(s.get(&id).is_none());
        assert!(
            s.secrets().is_empty(),
            "delete removes the keychain item too"
        );
        assert!(!s.delete(&id).expect("delete again"));
        assert!(
            CredentialStore::load(&p, MemoryStore::new())
                .expect("reload")
                .list()
                .is_empty()
        );
        assert!(p.with_extension("toml.bak").exists());
    }

    #[test]
    fn invalid_input_is_rejected() {
        let p = tmp("patterns");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        for bad in ["", "host name", "a/b", "?x", "x\n"] {
            let mut c = sample();
            c.hosts = vec![bad.into()];
            assert!(
                matches!(s.add(c, &Secret::from_slice(b"x")), Err(Error::Invalid(_))),
                "{bad:?}"
            );
        }
        let mut c = sample();
        c.username = Some("a\u{7}".into());
        assert!(matches!(
            s.add(c, &Secret::from_slice(b"x")),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            s.add(sample(), &Secret::new(vec![b'x'; MAX_SECRET + 1])),
            Err(Error::Invalid(_))
        ));
        // 64 long patterns exceed the portable 2560-byte record limit.
        let mut big = sample();
        big.hosts = (0..64)
            .map(|i| format!("{i:02}{}", "h".repeat(60)))
            .collect();
        assert!(matches!(
            s.add(big, &Secret::from_slice(b"x")),
            Err(Error::Invalid(_))
        ));
        assert!(s.secrets().is_empty());
    }

    #[test]
    fn allows_host_and_release_use_the_keychain_scope() {
        let p = tmp("hosts");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        let allows = |h: &str| s.allows_host(&id, h).expect("allows_host");
        assert!(allows("fw1.lab.example"));
        assert!(allows("FW1.LAB.EXAMPLE"));
        assert!(allows("a.b.lab.example"));
        assert!(allows("10.0.0.7"));
        assert!(!allows("lab.example"));
        assert!(!allows("fw1.lab.example.evil.com"));
        assert!(!allows("10.0.1.7"));
        assert!(
            !s.allows_host("c-unknown", "fw1.lab.example")
                .expect("unknown")
        );
        assert!(matches!(
            s.release_for_host(&id, "evil.com"),
            Err(Error::HostNotAllowed { .. })
        ));
        let r = s.release_for_host(&id, "fw1.lab.example").expect("allowed");
        assert_eq!(r.secret.expose(), b"pw");
        assert_eq!(r.username.as_deref(), Some("labadmin"));
        assert_eq!(
            format!("{r:?}"),
            "Release { username: Some(\"labadmin\"), secret: Secret(***) }"
        );

        let any = s
            .add(
                Credential::new("Any", Kind::Password),
                &Secret::from_slice(b"x"),
            )
            .expect("add");
        assert!(s.allows_host(&any, "anything.at.all").expect("any"));

        // A keychain item missing behind an index row is reported, never silently replaced.
        s.secrets().delete(&any).expect("delete");
        assert!(matches!(s.secret(&any), Err(Error::MissingSecret(_))));
        assert!(matches!(
            s.allows_host(&any, "x"),
            Err(Error::MissingSecret(_))
        ));
    }

    #[test]
    fn rejected_credentials_are_not_released_until_rotated_or_confirmed() {
        let p = tmp("rejected");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s.add(sample(), &Secret::from_slice(b"stale")).expect("add");
        s.mark_rejected(&id);
        assert!(s.is_rejected(&id));
        assert!(matches!(
            s.release_for_host(&id, "fw1.lab.example"),
            Err(Error::Rejected(_))
        ));
        s.confirm(&id);
        assert!(s.release_for_host(&id, "fw1.lab.example").is_ok());
        s.mark_rejected(&id);
        s.rotate(&id, &Secret::from_slice(b"fresh"))
            .expect("rotate");
        assert!(!s.is_rejected(&id));
        assert_eq!(
            s.release_for_host(&id, "fw1.lab.example")
                .expect("release")
                .secret
                .expose(),
            b"fresh"
        );
        s.mark_rejected("c-unknown");
        assert!(!s.is_rejected("c-unknown"));
    }

    // ---------- External sources (VAULT-102) ----------

    use crate::external::{
        BitwardenField, CliText, ExecIdentity, ExternalRef, FetchContext, FetchOptions, Problem,
        Provider, ProviderKind, Providers, TrustProblem, Version,
    };

    const CANARY: &str = "CANARY-EXT-5eb63bbbe0";

    fn fake_identity(kind: ProviderKind) -> ExecIdentity {
        ExecIdentity {
            provider: kind,
            found_at: PathBuf::from("/fake/bin/cli"),
            canonical: PathBuf::from("/fake/bin/cli"),
            executed: PathBuf::from("/fake/bin/cli"),
            standard_dir: true,
            owner_uid: Some(0),
            owner_name: Some("root".into()),
            dev: 1,
            ino: 2,
            size: 3,
            mtime_secs: 4,
            mtime_nanos: 5,
        }
    }

    /// An in-process provider that counts fetches and returns a fixed answer. Its executable identity is fixed;
    /// `changed` makes it report a different file.
    struct FakeProvider {
        kind: ProviderKind,
        calls: Arc<AtomicUsize>,
        answer: fn() -> Result<Secret>,
        confirmed: Mutex<Option<ExecIdentity>>,
        changed: Arc<AtomicBool>,
    }

    impl Provider for FakeProvider {
        fn kind(&self) -> ProviderKind {
            self.kind
        }
        fn identity(&self) -> Result<ExecIdentity> {
            let mut id = fake_identity(self.kind);
            if self.changed.load(Ordering::SeqCst) {
                id.size += 1;
            }
            Ok(id)
        }
        fn confirmed(&self) -> Option<ExecIdentity> {
            self.confirmed.lock().expect("lock").clone()
        }
        fn set_confirmed(&self, identity: Option<ExecIdentity>) {
            *self.confirmed.lock().expect("lock") = identity;
        }
        fn available(&self) -> Result<Version> {
            Ok(Version {
                identity: self.verify()?,
                version: "fake".into(),
            })
        }
        fn fetch(&self, r: &ExternalRef, _ctx: &FetchContext<'_>) -> Result<Secret> {
            assert_eq!(r.kind(), self.kind);
            self.verify()?;
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.answer)()
        }
    }

    struct Fakes {
        providers: Arc<Providers>,
        calls: Arc<AtomicUsize>,
        changed: Arc<AtomicBool>,
    }

    fn fake_providers(answer: fn() -> Result<Secret>) -> Fakes {
        let calls = Arc::new(AtomicUsize::new(0));
        let changed = Arc::new(AtomicBool::new(false));
        let mk = |kind| -> Box<dyn Provider> {
            Box::new(FakeProvider {
                kind,
                calls: calls.clone(),
                answer,
                confirmed: Mutex::new(None),
                changed: changed.clone(),
            })
        };
        Fakes {
            providers: Arc::new(Providers::new(
                mk(ProviderKind::OnePassword),
                mk(ProviderKind::Bitwarden),
                mk(ProviderKind::KeePassXc),
            )),
            calls,
            changed,
        }
    }

    /// A store over `secrets` with fake providers, each executable already confirmed (kept in `secrets`).
    fn confirmed_store<S: SecretStore>(p: &Path, secrets: S, f: &Fakes) -> CredentialStore<S> {
        let s = CredentialStore::load(p, secrets)
            .expect("load")
            .with_providers(f.providers.clone());
        for k in ProviderKind::ALL {
            s.confirm_provider(&fake_identity(k)).expect("confirm");
        }
        s
    }

    fn op_credential() -> Credential {
        let mut c = Credential::new("Core switches (1Password)", Kind::Password);
        c.username = Some("netops".into());
        c.hosts = vec!["*.core.example".into()];
        c.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Network/core-sw/password".into(),
        });
        c
    }

    /// prepare → fetch (worker thread) → finish.
    fn release<S: SecretStore>(s: &CredentialStore<S>, id: &str, host: &str) -> Result<Release> {
        let p = s.prepare_release(id, host)?;
        let secret = s.fetch(&p, FetchOptions::default()).wait_result()?;
        s.finish_release(p, secret)
    }

    /// Windows can't yet stop a password-manager CLI and its helpers, so external sources are refused there, before
    /// anything is stored (the Unix-only tests above cover the feature itself).
    #[test]
    fn windows_refuses_password_manager_sources() {
        let p = tmp("ext-windows");
        let store = TestStore::default();
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, &store, &f);
        let r = s.add_external(op_credential());
        if cfg!(windows) {
            assert!(
                matches!(
                    r,
                    Err(Error::Provider {
                        problem: Problem::UnsupportedOs,
                        ..
                    })
                ),
                "{r:?}"
            );
            assert!(s.list().is_empty(), "nothing is stored");
        } else {
            assert!(r.is_ok(), "{r:?}");
        }
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn external_source_lives_in_the_keychain_record_and_the_index_only_names_the_provider() {
        let p = tmp("ext-roundtrip");
        let store = TestStore::default();
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, &store, &f);
        let id = s.add_external(op_credential()).expect("add");
        let mut bw = Credential::new("Bitwarden one", Kind::Password);
        bw.hosts = vec!["fw1.example".into()];
        bw.source = Some(ExternalRef::Bitwarden {
            item_id: "0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab".into(),
            field: BitwardenField::Password,
        });
        let id_bw = s.add_external(bw).expect("add bw");

        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("provider = \"onepassword\""), "{text}");
        assert!(text.contains("provider = \"bitwarden\""), "{text}");
        for needle in [
            "op://", "core-sw", "Network", "0b2c5f3e", "netops", CANARY, "/fake",
        ] {
            assert!(!text.contains(needle), "{needle} leaked into the index");
        }

        store.gets.store(0, Ordering::SeqCst);
        let s2 = CredentialStore::load(&p, &store)
            .expect("reload")
            .with_providers(f.providers.clone());
        assert_eq!(
            s2.get(&id).expect("row").provider,
            Some(ProviderKind::OnePassword)
        );
        assert_eq!(
            store.gets.load(Ordering::SeqCst),
            0,
            "listing read the keychain"
        );
        assert_eq!(
            s2.details(&id).expect("details").source,
            op_credential().source
        );
        assert_eq!(
            s2.details(&id_bw)
                .expect("details")
                .source
                .map(|r| r.kind()),
            Some(ProviderKind::Bitwarden)
        );
        let plain = s
            .add(sample(), &Secret::from_slice(b"pw"))
            .expect("add plain");
        assert_eq!(
            &store.get(&plain).expect("get").expect("some").expose()[..4],
            b"MXK\x01"
        );
        assert_eq!(
            &store.get(&id).expect("get").expect("some").expose()[..4],
            b"MXK\x02"
        );
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn external_credentials_need_a_host_scope() {
        let p = tmp("ext-scope-required");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let mut any = op_credential();
        any.hosts.clear();
        let e = s.add_external(any.clone()).expect_err("empty scope");
        assert!(e.to_string().contains("at least one allowed host"), "{e}");
        let id = s.add_external(op_credential()).expect("add");
        assert!(matches!(s.update(&id, any), Err(Error::Invalid(_))));
        // A keychain record rewritten to an empty scope is malformed, never "any host".
        let blob = s.secrets().get(&id).expect("get").expect("some");
        let mut b = blob.expose().to_vec();
        // kind, user flag, user (u16 + "netops"), then the host count.
        let at = 4 + 1 + 1 + 2 + "netops".len();
        assert_eq!(&b[at..at + 2], &[0, 1]);
        let host_len = 2 + "*.core.example".len();
        b.drain(at + 2..at + 2 + host_len);
        b[at + 1] = 0;
        s.secrets().set(&id, &Secret::new(b)).expect("set");
        assert!(matches!(
            s.prepare_release(&id, "anything.example"),
            Err(Error::Backend(_))
        ));
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn prepare_checks_scope_and_rejected_before_any_fetch_and_describes_the_card() {
        let p = tmp("ext-scope");
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");

        let e = s
            .prepare_release(&id, "evil.example")
            .expect_err("out of scope");
        assert!(matches!(e, Error::HostNotAllowed { .. }));
        s.mark_rejected(&id);
        assert!(matches!(
            s.prepare_release(&id, "sw1.core.example"),
            Err(Error::Rejected(_))
        ));
        s.confirm(&id);
        assert_eq!(
            f.calls.load(Ordering::SeqCst),
            0,
            "provider asked before the checks passed"
        );

        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        assert_eq!(pending.provider(), Some(ProviderKind::OnePassword));
        assert_eq!(
            pending.card_text(),
            "Fetch op://Network/core-sw/password from 1Password for netops@sw1.core.example"
        );
        assert_eq!(
            pending.executable.as_ref().map(|i| i.canonical.clone()),
            Some(PathBuf::from("/fake/bin/cli"))
        );
        assert_eq!(f.calls.load(Ordering::SeqCst), 0, "prepare must not fetch");
        assert!(!format!("{pending:?}").contains(CANARY));

        let r = s.finish_release(
            pending,
            s.fetch(
                &s.prepare_release(&id, "sw1.core.example").expect("p"),
                FetchOptions::default(),
            )
            .wait_result()
            .expect("fetch"),
        );
        let r = r.expect("release");
        assert_eq!(r.secret.expose(), CANARY.as_bytes());
        assert_eq!(r.username.as_deref(), Some("netops"));
        assert!(!format!("{r:?}").contains(CANARY));
        // Never cached: every release asks again.
        release(&s, &id, "sw1.core.example").expect("again");
        assert_eq!(f.calls.load(Ordering::SeqCst), 2);
        // The synchronous API refuses external sources instead of blocking the caller.
        let e = s
            .release_for_host(&id, "sw1.core.example")
            .expect_err("sync");
        assert!(e.to_string().contains("prepare_release"), "{e}");
        assert_eq!(f.calls.load(Ordering::SeqCst), 2);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn fetch_runs_on_a_worker_thread_not_the_callers() {
        let p = tmp("ext-thread");
        static CALLER: OnceLock<std::thread::ThreadId> = OnceLock::new();
        static WORKER: OnceLock<std::thread::ThreadId> = OnceLock::new();
        let f = fake_providers(|| {
            let _ = WORKER.set(std::thread::current().id());
            Ok(Secret::from_slice(b"x"))
        });
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        let _ = CALLER.set(std::thread::current().id());
        release(&s, &id, "sw1.core.example").expect("release");
        assert_ne!(CALLER.get(), WORKER.get());
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn an_unconfirmed_or_changed_executable_blocks_the_release() {
        let p = tmp("ext-trust");
        let store = MemoryStore::new();
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = CredentialStore::load(&p, &store)
            .expect("load")
            .with_providers(f.providers.clone());
        let id = s.add_external(op_credential()).expect("add");
        let e = s
            .prepare_release(&id, "sw1.core.example")
            .expect_err("unconfirmed");
        let Error::Untrusted(u) = &e else {
            panic!("{e:?}")
        };
        assert_eq!(u.problem, TrustProblem::NotConfirmed);
        assert_eq!(u.found, Some(fake_identity(ProviderKind::OnePassword)));

        // Confirmed: kept in the keychain (not the index), survives a reload.
        s.confirm_provider(&fake_identity(ProviderKind::OnePassword))
            .expect("confirm");
        assert!(store.get("trust.onepassword").expect("get").is_some());
        assert!(!std::fs::read_to_string(&p).expect("read").contains("trust"));
        let f2 = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let s2 = CredentialStore::load(&p, &store)
            .expect("reload")
            .with_providers(f2.providers.clone());
        release(&s2, &id, "sw1.core.example").expect("confirmed after reload");

        // The file changes: blocked before the card, and a stale confirmation can't be replayed.
        f2.changed.store(true, Ordering::SeqCst);
        let e = s2
            .prepare_release(&id, "sw1.core.example")
            .expect_err("changed");
        assert!(
            matches!(&e, Error::Untrusted(u) if u.problem == TrustProblem::Changed),
            "{e:?}"
        );
        assert!(matches!(
            s2.confirm_provider(&fake_identity(ProviderKind::OnePassword)),
            Err(Error::Untrusted(_))
        ));
        assert_eq!(f2.calls.load(Ordering::SeqCst), 1);
        s2.forget_provider(ProviderKind::OnePassword)
            .expect("forget");
        assert!(store.get("trust.onepassword").expect("get").is_none());
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn a_credential_changed_during_the_fetch_is_not_released() {
        let p = tmp("ext-generation");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch");
        let mut moved = op_credential();
        moved.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Network/other/password".into(),
        });
        s.update(&id, moved).expect("update");
        assert!(matches!(
            s.finish_release(pending, secret),
            Err(Error::Inconsistent(_))
        ));
        // An unrelated change is fine.
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch");
        s.add(sample(), &Secret::from_slice(b"pw"))
            .expect("unrelated");
        s.finish_release(pending, secret).expect("still fine");
        // Deleted meanwhile: refused.
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch");
        s.delete(&id).expect("delete");
        assert!(s.finish_release(pending, secret).is_err());
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn provider_failure_is_an_error_never_a_fallback() {
        let p = tmp("ext-fail");
        let f = fake_providers(|| {
            Err(Error::Locked {
                provider: ProviderKind::OnePassword,
                cli_text: CliText::None,
            })
        });
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        assert!(matches!(
            release(&s, &id, "sw1.core.example"),
            Err(Error::Locked { .. })
        ));
        assert_eq!(f.calls.load(Ordering::SeqCst), 1);

        // Oversized or empty answers are refused like a stored secret would be, without echoing the value.
        let f = fake_providers(|| {
            Ok(Secret::new(
                CANARY.repeat(MAX_SECRET / CANARY.len() + 1).into_bytes(),
            ))
        });
        let mut s = confirmed_store(&tmp("ext-big"), MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        let e = release(&s, &id, "sw1.core.example").expect_err("too big");
        assert!(
            matches!(
                &e,
                Error::Provider {
                    problem: Problem::TooLong,
                    ..
                }
            ),
            "{e:?}"
        );
        assert!(!e.to_string().contains(CANARY));
        assert!(!format!("{e:?}").contains(CANARY));

        let f = fake_providers(|| Ok(Secret::new(Vec::new())));
        let mut s = confirmed_store(&tmp("ext-empty"), MemoryStore::new(), &f);
        let id = s.add_external(op_credential()).expect("add");
        assert!(matches!(
            release(&s, &id, "sw1.core.example"),
            Err(Error::Provider {
                problem: Problem::Empty,
                ..
            })
        ));
    }

    /// F19: no unscoped route to a password or a provider.
    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn secret_is_only_for_stored_key_passphrases() {
        let p = tmp("ext-secret");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        let pw = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        assert!(matches!(s.secret(&pw), Err(Error::Invalid(_))));
        let key = s
            .add(
                Credential::new("Deploy key", Kind::KeyPassphrase),
                &Secret::from_slice(b"pp"),
            )
            .expect("add key");
        assert_eq!(s.secret(&key).expect("passphrase").expose(), b"pp");
        let mut ext_key = op_credential();
        ext_key.kind = Kind::KeyPassphrase;
        let ext = s.add_external(ext_key).expect("add ext key");
        assert!(matches!(s.secret(&ext), Err(Error::Invalid(_))));
        let ext_pw = s.add_external(op_credential()).expect("add ext");
        assert!(matches!(s.secret(&ext_pw), Err(Error::Invalid(_))));
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn external_credentials_reject_stored_secret_operations() {
        let p = tmp("ext-ops");
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, MemoryStore::new(), &f);
        assert!(matches!(
            s.add(op_credential(), &Secret::from_slice(b"pw")),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(s.add_external(sample()), Err(Error::Invalid(_))));
        let mut bad = op_credential();
        bad.source = Some(ExternalRef::OnePassword {
            item_ref: "op://only/two".into(),
        });
        assert!(matches!(s.add_external(bad), Err(Error::Invalid(_))));
        let mut missing_db = op_credential();
        missing_db.source = Some(ExternalRef::KeePassXc {
            database_path: std::env::temp_dir().join("myxterm-no-such-db.kdbx"),
            entry_path: "e".into(),
        });
        assert!(matches!(s.add_external(missing_db), Err(Error::Invalid(_))));
        assert!(s.list().is_empty(), "nothing saved after refused adds");

        let id = s.add_external(op_credential()).expect("add");
        let e = s
            .rotate(&id, &Secret::from_slice(b"new"))
            .expect_err("rotate external");
        assert!(e.to_string().contains("1Password"), "{e}");
        let mut plain = op_credential();
        plain.source = None;
        assert!(matches!(s.update(&id, plain), Err(Error::Invalid(_))));
        let mut moved = op_credential();
        moved.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Network/core-sw-2/password".into(),
        });
        s.update(&id, moved.clone()).expect("update ref");
        assert_eq!(s.details(&id).expect("details").source, moved.source);

        let plain_id = s
            .add(sample(), &Secret::from_slice(b"old-stored-secret"))
            .expect("add plain");
        let mut to_ext = sample();
        to_ext.source = op_credential().source;
        s.update(&plain_id, to_ext).expect("to external");
        assert_eq!(
            s.get(&plain_id).expect("row").provider,
            Some(ProviderKind::OnePassword)
        );
        assert_eq!(
            release(&s, &plain_id, "fw1.lab.example")
                .expect("release")
                .secret
                .expose(),
            b"x"
        );
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn index_provider_hint_disagreeing_with_the_record_releases_nothing() {
        let p = tmp("ext-inconsistent");
        let store = MemoryStore::new();
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, &store, &f);
        let id = s.add_external(op_credential()).expect("add");
        let plain = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        let edited = text
            .replacen("provider = \"onepassword\"\n", "", 1)
            .replacen(
                &format!("id = \"{plain}\"\n"),
                &format!("id = \"{plain}\"\nprovider = \"bitwarden\"\n"),
                1,
            );
        assert_ne!(edited, text);
        std::fs::write(&p, edited).expect("write");
        let s2 = CredentialStore::load(&p, &store)
            .expect("reload")
            .with_providers(f.providers.clone());
        for (cid, host) in [(&id, "sw1.core.example"), (&plain, "fw1.lab.example")] {
            assert!(
                matches!(s2.prepare_release(cid, host), Err(Error::Inconsistent(_))),
                "{cid}"
            );
        }
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    // Password-manager sources are refused on Windows (see `windows_refuses_password_manager_sources`).
    #[cfg(not(windows))]
    #[test]
    fn malformed_v2_records_are_errors() {
        let p = tmp("ext-malformed");
        let store = MemoryStore::new();
        let f = fake_providers(|| Ok(Secret::from_slice(b"x")));
        let mut s = confirmed_store(&p, &store, &f);
        let id = s.add_external(op_credential()).expect("add");
        let good = Secret::from_slice(store.get(&id).expect("get").expect("some").expose());
        let tamper = |fx: &dyn Fn(&mut Vec<u8>)| {
            let mut b = good.expose().to_vec();
            fx(&mut b);
            store.set(&id, &Secret::new(b)).expect("set");
            s.prepare_release(&id, "sw1.core.example")
        };
        assert!(matches!(
            tamper(&|b| {
                let n = b.len();
                b[n - 1] = 1;
                b.push(b'z');
            }),
            Err(Error::Backend(_))
        ));
        let tag_at = good.expose().len() - 4 - 2 - "op://Network/core-sw/password".len() - 1;
        assert!(matches!(tamper(&|b| b[tag_at] = 9), Err(Error::Backend(_))));
        assert!(matches!(
            tamper(&|b| {
                let start = tag_at + 3;
                b[start..start + 5].copy_from_slice(b"xx://");
            }),
            Err(Error::Backend(_))
        ));
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn glob_matching() {
        assert!(host_matches("*", ""));
        assert!(host_matches("*", "x"));
        assert!(host_matches("a*b*c", "aXXbYYc"));
        assert!(host_matches("a*b*c", "abc"));
        assert!(!host_matches("a*b*c", "abcd"));
        assert!(host_matches("**", "zz"));
        assert!(!host_matches("host", "host2"));
        assert!(host_matches("Host", "hOST"));
        assert!(host_matches("*-sw-*.dc1", "core-sw-02.dc1"));
        // Pathological pattern stays fast (no exponential backtracking).
        let long = "a".repeat(255);
        assert!(!host_matches(&"*a".repeat(100), &format!("{long}b")));
    }

    // ---- VNC identity scope (PROTO-004): blocking tests 1-9 of the design gate. ----

    const SERVER: &str = "desk.example";
    const TUNNEL: &str = "bastion.example";

    fn direct() -> String {
        vnc_identity(SERVER, 5900, None).expect("direct identity")
    }

    fn tunnelled() -> String {
        vnc_identity(SERVER, 5900, Some((TUNNEL, 22))).expect("tunnelled identity")
    }

    /// Test 9: neither host of the identity (nor the identity itself) in a text.
    fn no_leak(text: &str) {
        for needle in [SERVER, TUNNEL, "vnc/", "vnc@"] {
            assert!(!text.contains(needle), "{needle} leaked: {text}");
        }
    }

    /// Test 9: an error's `Display` and `Debug` don't name the identity's hosts.
    fn no_leak_err(e: &Error) {
        no_leak(&format!("{e}"));
        no_leak(&format!("{e:?}"));
    }

    fn remember_vnc<S: SecretStore>(
        s: &mut CredentialStore<S>,
        identity: &str,
        unencrypted: bool,
        secret: &[u8],
    ) -> String {
        s.remember_identity(
            &RememberIdentity {
                label: "VNC Desk",
                username: None,
                identity,
                allow_unencrypted: unencrypted,
            },
            &Secret::from_slice(secret),
        )
        .expect("remember_identity")
    }

    fn to_identity(identity: &str) -> IdentityDestination<'_> {
        IdentityDestination {
            identity,
            encrypted: true,
            prod: false,
        }
    }

    /// Test 1: the grammar.
    #[test]
    fn identity_grammar_accepts_both_forms_and_refuses_the_rest() {
        assert_eq!(direct(), "vnc/desk.example:5900");
        assert_eq!(tunnelled(), "vnc@bastion.example:22/desk.example:5900");
        let p = parse_identity("vnc@bastion.example:22/desk.example:5900").expect("parse");
        assert_eq!((p.server.host, p.server.port), ("desk.example", 5900));
        let via = p.via.expect("via");
        assert_eq!((via.host, via.port), ("bastion.example", 22));
        assert!(
            parse_identity("vnc/desk.example:5900")
                .expect("direct")
                .via
                .is_none()
        );
        for ok in [
            "vnc/[2001:db8::1]:5900",
            "vnc/192.0.2.10:1",
            "vnc/fe80::1%en0:65535",
            "vnc@jump_1.example:2222/127.0.0.1:5900",
        ] {
            assert!(valid_identity(ok), "{ok}");
        }
        let long_host = format!("{}.example", "a".repeat(254));
        let long_via = format!("{}.example", "b".repeat(253));
        let max = format!("vnc@{long_via}:65535/{long_host}:65535");
        assert_eq!(max.len(), MAX_IDENTITY);
        assert!(valid_identity(&max));
        let over = format!("vnc@{long_via}:65535/a{long_host}:65535");
        assert_eq!(over.len(), MAX_IDENTITY + 1);
        for bad in [
            "vnc/Desk.example:5900",
            "VNC/desk.example:5900",
            "vnc/*.example:5900",
            "vnc/desk*:5900",
            "vnc/desk.example:5900/x",
            "vnc//desk.example:5900",
            "vnc/desk.example:5900@bastion.example:22",
            "vnc@bastion.example:22@jump.example:22/desk.example:5900",
            "vnc/:5900",
            "vnc@:22/desk.example:5900",
            "vnc/desk.example:0",
            "vnc/desk.example:65536",
            "vnc/desk.example:05900",
            "vnc/desk.example:",
            "vnc/desk.example",
            "vnc/desk.example:+59",
            "rdp/desk.example:3389",
            "vncs/desk.example:5900",
            "ssh@bastion.example:22/desk.example:5900",
            "vnc desk.example:5900",
            "",
            "vnc",
            over.as_str(),
        ] {
            assert!(!valid_identity(bad), "{bad:?}");
        }
        // Upper case is folded by the builder, never by the matcher.
        assert_eq!(
            vnc_identity("DESK.Example", 5900, None).expect("folded"),
            direct()
        );
        for (host, port, via) in [
            ("desk.example", 0u16, None),
            ("", 5900, None),
            ("desk/x", 5900, None),
            ("desk.example", 5900, Some(("bastion.example/x", 22u16))),
            ("desk.example", 5900, Some(("bastion@example", 22))),
            ("desk.example", 5900, Some(("bastion.example", 0))),
            ("*", 5900, None),
        ] {
            let e = vnc_identity(host, port, via).expect_err("refused");
            assert!(matches!(e, Error::Invalid(_)));
            no_leak_err(&e);
        }
        // Two tunnels to the same loopback forward give different strings; so do direct and tunnelled.
        let a = vnc_identity("127.0.0.1", 5900, Some(("bastion-a.example", 22))).expect("a");
        let b = vnc_identity("127.0.0.1", 5900, Some(("bastion-b.example", 22))).expect("b");
        let c = vnc_identity("127.0.0.1", 5900, Some(("bastion-a.example", 2222))).expect("c");
        let d = vnc_identity("127.0.0.1", 5900, None).expect("d");
        assert!(a != b && a != c && b != c && a != d && b != d);
    }

    fn rec(kind: Kind, user: Option<&str>, hosts: &[&str]) -> Record {
        Record {
            kind,
            username: user.map(str::to_string),
            scope_kind: ScopeKind::Hosts,
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
            source: None,
            allow_unencrypted: false,
            secret: Secret::from_slice(b"pw"),
        }
    }

    /// Test 2 (golden bytes): host credentials encode exactly as before versions 4 existed.
    #[test]
    fn host_records_encode_byte_for_byte_as_versions_1_to_3() {
        let v1 = rec(Kind::Password, Some("ops"), &["db1.example"]);
        let mut want: Vec<u8> = b"MXK\x01\x00\x01\x00\x03ops\x00\x01\x00\x0bdb1.example".to_vec();
        want.extend_from_slice(b"\x00\x00\x00\x02pw");
        assert_eq!(v1.encode().expose(), want.as_slice());
        let any = rec(Kind::KeyPassphrase, None, &[]);
        assert_eq!(
            any.encode().expose(),
            b"MXK\x01\x01\x00\x00\x00\x00\x00\x00\x02pw".as_slice()
        );
        let mut v2 = rec(Kind::Password, None, &["sw1.example"]);
        v2.source = Some(ExternalRef::OnePassword {
            item_ref: "op://v/i/p".into(),
        });
        v2.secret = Secret::new(Vec::new());
        let mut want: Vec<u8> = b"MXK\x02\x00\x00\x00\x01\x00\x0bsw1.example".to_vec();
        want.extend_from_slice(b"\x01\x00\x0aop://v/i/p\x00\x00\x00\x00");
        assert_eq!(v2.encode().expose(), want.as_slice());
        let mut v3 = rec(Kind::Password, None, &["ftp.example"]);
        v3.allow_unencrypted = true;
        let mut want: Vec<u8> = b"MXK\x03\x00\x00\x00\x01\x00\x0bftp.example".to_vec();
        want.extend_from_slice(b"\x00\x01\x00\x00\x00\x02pw");
        assert_eq!(v3.encode().expose(), want.as_slice());
        // And they still decode as host credentials.
        for r in [v1, any, v3] {
            let back = Record::decode("c-1", &r.encode()).expect("decode");
            assert_eq!(back.scope_kind, ScopeKind::Hosts);
            assert_eq!(back.hosts, r.hosts);
        }
    }

    fn identity_rec(unencrypted: bool) -> Record {
        Record {
            kind: Kind::Password,
            username: Some("u".into()),
            scope_kind: ScopeKind::Identity,
            hosts: vec![tunnelled()],
            source: None,
            allow_unencrypted: unencrypted,
            secret: Secret::from_slice(b"pw"),
        }
    }

    /// Test 2: version 4 round-trips; wrong flags, two hosts, a source or a key passphrase are malformed.
    #[test]
    fn v4_records_round_trip_and_anything_else_is_malformed() {
        for unenc in [false, true] {
            let r = identity_rec(unenc);
            let blob = r.encode();
            assert_eq!(&blob.expose()[..4], b"MXK\x04");
            let flags_at = blob.len() - 4 - 2 - 1;
            assert_eq!(blob.expose()[flags_at], if unenc { 0x03 } else { 0x02 });
            let back = Record::decode("c-1", &blob).expect("decode");
            assert_eq!(back.scope_kind, ScopeKind::Identity);
            assert_eq!(back.hosts, vec![tunnelled()]);
            assert_eq!(back.allow_unencrypted, unenc);
            assert_eq!(back.username.as_deref(), Some("u"));
            assert_eq!(back.secret.expose(), b"pw");
        }
        let good = identity_rec(false).encode();
        let flags_at = good.len() - 4 - 2 - 1;
        let malformed = |b: Vec<u8>| {
            let e = Record::decode("c-1", &Secret::new(b))
                .err()
                .expect("malformed");
            assert!(matches!(e, Error::Backend(_)), "{e}");
            no_leak_err(&e);
        };
        for flags in [0x00u8, 0x01, 0x04, 0x06, 0x80] {
            let mut b = good.expose().to_vec();
            b[flags_at] = flags;
            malformed(b);
        }
        // The identity bit under version 3 is malformed too.
        let mut b = good.expose().to_vec();
        b[3] = 0x03;
        malformed(b);
        // Two host entries.
        let mut two = identity_rec(false);
        two.hosts.push(direct());
        malformed(two.encode().expose().to_vec());
        // No host entry.
        let mut none = identity_rec(false);
        none.hosts.clear();
        malformed(none.encode().expose().to_vec());
        // A host pattern instead of an identity.
        let mut pattern = identity_rec(false);
        pattern.hosts = vec!["*".into()];
        malformed(pattern.encode().expose().to_vec());
        // A key passphrase.
        let mut key = identity_rec(false);
        key.kind = Kind::KeyPassphrase;
        malformed(key.encode().expose().to_vec());
        // A source (written by hand: the encoder never puts one in a v4 record).
        let mut src = identity_rec(false);
        src.source = Some(ExternalRef::OnePassword {
            item_ref: "op://v/i/p".into(),
        });
        src.secret = Secret::new(Vec::new());
        malformed(src.encode().expose().to_vec());
        // A version 4 record without the identity bit is never written.
        let mut b = good.expose().to_vec();
        b[flags_at] = 0x01;
        malformed(b);
    }

    /// The version 3 decoder as it shipped before version 4, kept as a fixture: what an older build does with a
    /// record. `Ok` = it would accept it (and use its hosts as patterns).
    fn old_v3_decode(blob: &[u8]) -> std::result::Result<Vec<String>, &'static str> {
        let mut r = Reader(blob);
        let (v2, v3) = match r.take(4).ok_or("short")? {
            m if m == b"MXK\x01" => (false, false),
            m if m == b"MXK\x02" => (true, false),
            m if m == b"MXK\x03" => (true, true),
            _ => return Err("unknown format or version"),
        };
        if r.u8().ok_or("short")? > 1 {
            return Err("kind");
        }
        let text = |r: &mut Reader<'_>| -> std::result::Result<String, &'static str> {
            let n = r.u16().ok_or("short")? as usize;
            let b = r.take(n).ok_or("short")?;
            String::from_utf8(b.to_vec()).map_err(|_| "utf-8")
        };
        match r.u8().ok_or("short")? {
            0 => {}
            1 => {
                text(&mut r)?;
            }
            _ => return Err("user flag"),
        }
        let n = r.u16().ok_or("short")? as usize;
        let mut hosts = Vec::new();
        for _ in 0..n {
            hosts.push(text(&mut r)?);
        }
        let mut source = false;
        if v2 {
            match r.u8().ok_or("short")? {
                0 => {}
                1 => {
                    text(&mut r)?;
                    source = true;
                }
                _ => return Err("source"),
            }
        }
        if v3 && r.u8().ok_or("short")? != 0x01 {
            return Err("flags");
        }
        let len = r.u32().ok_or("short")? as usize;
        if (source && len != 0) || (!source && (len == 0 || len > MAX_SECRET)) {
            return Err("secret length");
        }
        r.take(len).ok_or("short")?;
        if !r.0.is_empty() {
            return Err("trailing data");
        }
        if !hosts.iter().all(|h| valid_pattern(h)) {
            return Err("invalid scope");
        }
        Ok(hosts)
    }

    /// The index row as it shipped before version 4 (`deny_unknown_fields`), kept as a fixture.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct OldIndexEntry {
        id: String,
        label: String,
        #[serde(default)]
        kind: Kind,
        #[serde(default)]
        require_presence: bool,
        #[serde(default)]
        provider: Option<ProviderKind>,
        #[serde(default)]
        unencrypted: bool,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OldFile {
        #[serde(default)]
        #[allow(dead_code)]
        version: u32,
        #[serde(default, rename = "credential")]
        credentials: Vec<OldIndexEntry>,
    }

    /// Test 3: an older build refuses the version 4 record (never reads the identity as a pattern), still loads the
    /// index, and delete removes a credential whose record can't be decoded.
    #[test]
    fn an_older_build_refuses_v4_loads_the_index_and_can_delete_it() {
        // The fixture accepts what older builds accepted.
        assert!(
            old_v3_decode(
                rec(Kind::Password, Some("ops"), &["db1.example"])
                    .encode()
                    .expose()
            )
            .is_ok()
        );
        let mut v3 = rec(Kind::Password, None, &["ftp.example"]);
        v3.allow_unencrypted = true;
        assert!(old_v3_decode(v3.encode().expose()).is_ok());
        assert_eq!(
            old_v3_decode(identity_rec(false).encode().expose()),
            Err("unknown format or version")
        );
        assert_eq!(
            old_v3_decode(identity_rec(true).encode().expose()),
            Err("unknown format or version")
        );

        let p = tmp("vnc-downgrade");
        let store = MemoryStore::new();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let host = s
            .add(sample(), &Secret::from_slice(b"host-pw"))
            .expect("add");
        let vnc = remember_vnc(&mut s, &tunnelled(), true, b"vnc-pw");
        let text = std::fs::read_to_string(&p).expect("index");
        no_leak(&text);
        let old: OldFile = toml::from_str(&text).expect("old index parses");
        assert_eq!(old.credentials.len(), 2);
        assert!(old.credentials.iter().any(|c| c.id == vnc && c.unencrypted));
        let blob = store.get(&vnc).expect("get").expect("some");
        assert!(old_v3_decode(blob.expose()).is_err());

        // A record this build can't decode (a newer version): details and release fail, delete works.
        store
            .set(&vnc, &Secret::from_slice(b"MXK\x09future"))
            .expect("set");
        let e = s.details(&vnc).expect_err("undecodable");
        assert!(matches!(e, Error::Backend(_)));
        assert!(
            s.release_identity(&vnc, &to_identity(&tunnelled()))
                .is_err()
        );
        assert!(s.delete(&vnc).expect("delete"));
        assert!(store.get(&vnc).expect("get").is_none());
        assert!(s.get(&vnc).is_none());
        let s2 = CredentialStore::load(&p, &store).expect("reload");
        assert_eq!(s2.list().len(), 1);
        assert!(s2.get(&host).is_some());
    }

    /// Test 4: host credentials (any host, `*`, `*example*`, `vnc*`, the server's own name) never reach a VNC
    /// identity, through `release_identity` or through a host path given the identity as a "host".
    #[test]
    fn host_credentials_never_release_to_a_vnc_identity() {
        let p = tmp("vnc-host-side");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ident = direct();
        let mut ids = Vec::new();
        for hosts in [&[][..], &["*"], &["*example*"], &["vnc*"], &[SERVER]] {
            let mut c = Credential::new("host", Kind::Password);
            c.hosts = hosts.iter().map(|h| h.to_string()).collect();
            ids.push(s.add(c, &Secret::from_slice(b"host-pw")).expect("add"));
        }
        for id in &ids {
            let e = s
                .release_identity(id, &to_identity(&ident))
                .expect_err("refused");
            assert!(matches!(e, Error::NotThisIdentity { .. }), "{e}");
            no_leak_err(&e);
            assert!(
                s.prepare_release_identity(id, &to_identity(&ident))
                    .is_err()
            );
            assert!(!s.allows_host(id, &ident).expect("allows_host"));
            let e = s.release_for_host(id, &ident).expect_err("refused");
            assert!(matches!(e, Error::HostNotAllowed { .. }), "{e}");
            no_leak_err(&e);
            for exact_scope in [false, true] {
                for prod in [false, true] {
                    let e = s
                        .release_to(
                            id,
                            &Destination {
                                host: &ident,
                                encrypted: true,
                                prod,
                                exact_scope,
                            },
                        )
                        .expect_err("refused");
                    no_leak_err(&e);
                }
            }
        }
        // Matching itself: no pattern matches a string that isn't a host name.
        for pattern in ["*", "**", "*example*", "vnc*", "*5900"] {
            assert!(!host_matches(pattern, &ident), "{pattern}");
            assert!(!host_matches(pattern, &tunnelled()), "{pattern}");
        }
        assert!(!scope_allows(&[], &ident));
        assert!(!scope_allows(&[], "a b"));
        assert!(scope_allows(&[], SERVER));
    }

    /// Test 5: the VNC credential never goes to a host (its server's name, with or without the port, or its own
    /// identity passed as a host), nor to another port, tunnel or form.
    #[test]
    fn a_vnc_credential_releases_only_to_its_own_identity() {
        let p = tmp("vnc-identity-side");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let tun = remember_vnc(&mut s, &tunnelled(), false, b"tunnel-pw");
        let dir = remember_vnc(&mut s, &direct(), false, b"direct-pw");
        for (id, own) in [(&tun, tunnelled()), (&dir, direct())] {
            for host in [SERVER, "desk.example:5900", own.as_str(), TUNNEL] {
                assert!(!s.allows_host(id, host).expect("allows_host"), "{host}");
                for e in [
                    s.release_for_host(id, host).expect_err("release_for_host"),
                    s.prepare_release(id, host).expect_err("prepare_release"),
                ] {
                    assert!(matches!(e, Error::IdentityOnly { .. }), "{e}");
                    no_leak_err(&e);
                }
                for exact_scope in [false, true] {
                    let to = Destination {
                        host,
                        encrypted: true,
                        prod: false,
                        exact_scope,
                    };
                    for e in [
                        s.release_to(id, &to).expect_err("release_to"),
                        s.prepare_release_to(id, &to)
                            .expect_err("prepare_release_to"),
                    ] {
                        assert!(matches!(e, Error::IdentityOnly { .. }), "{e}");
                        no_leak_err(&e);
                    }
                }
            }
            let c = s.details(id).expect("details");
            assert_eq!(c.scope_kind, ScopeKind::Identity);
            assert_eq!(c.identity(), Some(own.as_str()));
            assert!(!c.allows_host(SERVER) && !c.allows_host(&own));
        }
        assert_eq!(
            s.release_identity(&tun, &to_identity(&tunnelled()))
                .expect("own")
                .secret
                .expose(),
            b"tunnel-pw"
        );
        assert_eq!(
            s.release_identity(&dir, &to_identity(&direct()))
                .expect("own")
                .secret
                .expose(),
            b"direct-pw"
        );
        let others = [
            vnc_identity(SERVER, 5901, Some((TUNNEL, 22))).expect("port"),
            vnc_identity(SERVER, 5900, Some(("bastion2.example", 22))).expect("tunnel"),
            vnc_identity(SERVER, 5900, Some((TUNNEL, 2222))).expect("tunnel port"),
            direct(),
            "vnc@BASTION.example:22/desk.example:5900".to_string(),
            format!("{} ", tunnelled()),
            String::new(),
        ];
        for other in &others {
            let e = s
                .release_identity(&tun, &to_identity(other))
                .expect_err("refused");
            assert!(matches!(e, Error::NotThisIdentity { .. }), "{e}");
            no_leak_err(&e);
        }
        let e = s
            .release_identity(&dir, &to_identity(&tunnelled()))
            .expect_err("tunnelled refused for direct");
        assert!(matches!(e, Error::NotThisIdentity { .. }));
        no_leak_err(&e);
        let e = s
            .release_identity(
                &dir,
                &to_identity(&vnc_identity(SERVER, 5901, None).expect("x")),
            )
            .expect_err("another port");
        no_leak_err(&e);
        // A rejected mark holds here too.
        s.mark_rejected(&dir);
        assert!(matches!(
            s.release_identity(&dir, &to_identity(&direct())),
            Err(Error::Rejected(_))
        ));
    }

    /// Test 6: the channel and PROD rules of `release_identity`.
    #[test]
    fn vnc_release_follows_the_unencrypted_and_prod_rules() {
        let p = tmp("vnc-channel");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let plain = remember_vnc(&mut s, &direct(), false, b"plain-pw");
        let flagged = remember_vnc(&mut s, &tunnelled(), true, b"flagged-pw");
        let to = |identity, encrypted, prod| IdentityDestination {
            identity,
            encrypted,
            prod,
        };
        let (d, t) = (direct(), tunnelled());
        let e = s
            .release_identity(&plain, &to(&d, false, false))
            .expect_err("no flag");
        assert!(matches!(e, Error::Unencrypted { prod: false, .. }));
        no_leak_err(&e);
        assert_eq!(
            s.release_identity(&flagged, &to(&t, false, false))
                .expect("flag")
                .secret
                .expose(),
            b"flagged-pw"
        );
        for id in [&plain, &flagged] {
            let ident = if id == &plain { &d } else { &t };
            let e = s
                .release_identity(id, &to(ident, false, true))
                .expect_err("PROD unencrypted");
            assert!(matches!(e, Error::Unencrypted { prod: true, .. }));
            no_leak_err(&e);
            assert!(s.release_identity(id, &to(ident, true, true)).is_ok());
        }
        // A release prepared before the store changed is checked again on the identity path.
        let pending = s
            .prepare_release_identity(&plain, &to(&d, true, false))
            .expect("prepare");
        no_leak(&format!("{pending:?}"));
        no_leak(&pending.card_text());
        s.rename(&plain, "VNC Desk 2").expect("rename");
        let secret = Secret::from_slice(b"plain-pw");
        assert_eq!(
            s.finish_release(pending, secret)
                .expect("finish")
                .secret
                .expose(),
            b"plain-pw"
        );
        // The flag must agree with the index hint.
        assert!(s.get(&flagged).expect("row").unencrypted);
        assert!(!s.get(&plain).expect("row").unencrypted);
    }

    /// Test 7: only `remember_identity` creates the kind; `update` can't change kind, identity or source, nor turn
    /// "may be sent unencrypted" on; it can turn it off. Rename and rotate work as for any credential.
    #[test]
    fn only_remember_identity_creates_a_vnc_credential_and_update_keeps_it() {
        let p = tmp("vnc-writes");
        let store = MemoryStore::new();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let mut c = Credential::new("vnc", Kind::Password);
        c.scope_kind = ScopeKind::Identity;
        c.hosts = vec![direct()];
        let e = s
            .add(c.clone(), &Secret::from_slice(b"pw"))
            .expect_err("add");
        assert!(matches!(e, Error::Invalid(_)));
        no_leak_err(&e);
        let mut ext = c.clone();
        ext.source = Some(ExternalRef::OnePassword {
            item_ref: "op://v/i/p".into(),
        });
        let e = s.add_external(ext).expect_err("add_external");
        assert!(matches!(e, Error::Invalid(_)));
        no_leak_err(&e);
        // As host patterns the identity isn't valid either (and isn't echoed).
        let mut as_hosts = Credential::new("vnc", Kind::Password);
        as_hosts.hosts = vec![direct()];
        let e = s
            .add(as_hosts, &Secret::from_slice(b"pw"))
            .expect_err("pattern");
        no_leak_err(&e);
        for host in [direct(), tunnelled()] {
            let e = s
                .remember(
                    &Remember {
                        label: "x",
                        username: None,
                        host: &host,
                        allow_unencrypted: false,
                    },
                    &Secret::from_slice(b"pw"),
                )
                .expect_err("remember");
            assert!(matches!(e, Error::Invalid(_)));
            no_leak_err(&e);
        }
        for bad in [
            "vnc/Desk.example:5900",
            "vnc/desk.example:0",
            "*",
            "desk.example",
        ] {
            let e = s
                .remember_identity(
                    &RememberIdentity {
                        label: "x",
                        username: None,
                        identity: bad,
                        allow_unencrypted: false,
                    },
                    &Secret::from_slice(b"pw"),
                )
                .expect_err("bad identity");
            no_leak_err(&e);
        }
        assert!(s.list().is_empty() && store.is_empty());

        let id = remember_vnc(&mut s, &tunnelled(), true, b"pw");
        let current = s.details(&id).expect("details");
        let refused = |s: &mut CredentialStore<&MemoryStore>, c: Credential| {
            let e = s.update(&id, c).expect_err("refused");
            assert!(matches!(e, Error::Invalid(_)), "{e}");
            no_leak_err(&e);
        };
        let mut to_hosts = current.clone();
        to_hosts.scope_kind = ScopeKind::Hosts;
        to_hosts.hosts = vec![SERVER.into()];
        refused(&mut s, to_hosts);
        let mut any = current.clone();
        any.scope_kind = ScopeKind::Hosts;
        any.hosts.clear();
        any.allow_unencrypted = false;
        refused(&mut s, any);
        let mut other = current.clone();
        other.hosts = vec![direct()];
        refused(&mut s, other);
        let mut key = current.clone();
        key.kind = Kind::KeyPassphrase;
        refused(&mut s, key);
        let mut src = current.clone();
        src.source = Some(ExternalRef::OnePassword {
            item_ref: "op://v/i/p".into(),
        });
        refused(&mut s, src);
        // Nothing changed.
        assert_eq!(s.details(&id).expect("details"), current);
        // Off works; on again doesn't.
        let mut off = current.clone();
        off.allow_unencrypted = false;
        s.update(&id, off.clone()).expect("turn off");
        assert!(!s.details(&id).expect("details").allow_unencrypted);
        assert!(!s.get(&id).expect("row").unencrypted);
        let mut on = off.clone();
        on.allow_unencrypted = true;
        refused(&mut s, on);
        assert!(!s.details(&id).expect("details").allow_unencrypted);
        // The user name and label may change; the scope stays.
        let mut renamed = off.clone();
        renamed.label = "VNC Desk (office)".into();
        renamed.username = Some("viewer".into());
        s.update(&id, renamed).expect("label and user");
        s.rename(&id, "VNC Desk").expect("rename");
        s.rotate(&id, &Secret::from_slice(b"new-pw"))
            .expect("rotate");
        let after = s.details(&id).expect("details");
        assert_eq!(after.scope_kind, ScopeKind::Identity);
        assert_eq!(after.identity(), Some(tunnelled().as_str()));
        assert_eq!(
            s.release_identity(&id, &to_identity(&tunnelled()))
                .expect("release")
                .secret
                .expose(),
            b"new-pw"
        );
        // A host credential can't become an identity credential.
        let host = s.add(sample(), &Secret::from_slice(b"pw")).expect("add");
        let mut becomes = s.details(&host).expect("details");
        becomes.scope_kind = ScopeKind::Identity;
        becomes.hosts = vec![direct()];
        let e = s.update(&host, becomes).expect_err("kind change");
        no_leak_err(&e);
        assert_eq!(
            s.details(&host).expect("details").scope_kind,
            ScopeKind::Hosts
        );
    }

    /// Test 8: a record that doesn't fit one OS credential is refused before anything is written.
    #[test]
    fn an_oversized_vnc_record_writes_nothing() {
        let p = tmp("vnc-size");
        let store = MemoryStore::new();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let long_host = format!("{}.example", "a".repeat(254));
        let long_via = format!("{}.example", "b".repeat(253));
        let ident = format!("vnc@{long_via}:65535/{long_host}:65535");
        assert_eq!(ident.len(), MAX_IDENTITY);
        let user = "\u{1d54f}".repeat(MAX_USERNAME);
        assert_eq!(user.len(), 4 * MAX_USERNAME);
        let e = s
            .remember_identity(
                &RememberIdentity {
                    label: "VNC big",
                    username: Some(&user),
                    identity: &ident,
                    allow_unencrypted: true,
                },
                &Secret::new(vec![b'x'; MAX_SECRET]),
            )
            .expect_err("too big");
        assert!(matches!(e, Error::Invalid(_)), "{e}");
        assert!(!format!("{e}{e:?}").contains(&long_host));
        assert!(store.is_empty() && s.list().is_empty());
        assert!(!p.exists(), "no index was written");
        // The same identity with an ordinary user name and password fits.
        let id = s
            .remember_identity(
                &RememberIdentity {
                    label: "VNC big",
                    username: Some("viewer"),
                    identity: &ident,
                    allow_unencrypted: false,
                },
                &Secret::from_slice(b"pw"),
            )
            .expect("fits");
        assert!(store.get(&id).expect("get").expect("some").len() < MAX_RECORD);
        // One byte more is refused by the grammar.
        let e = s
            .remember_identity(
                &RememberIdentity {
                    label: "VNC big",
                    username: None,
                    identity: &format!("vnc@{long_via}:65535/a{long_host}:65535"),
                    allow_unencrypted: false,
                },
                &Secret::from_slice(b"pw"),
            )
            .expect_err("541 bytes");
        assert!(!format!("{e}{e:?}").contains(&long_host));
        assert_eq!(s.list().len(), 1);
    }

    /// Test 9: `Debug` of the identity types and of a VNC credential never prints the hosts; the index file doesn't
    /// hold them either.
    #[test]
    fn debug_output_never_names_the_identity_hosts() {
        let t = tunnelled();
        no_leak(&format!("{:?}", to_identity(&t)));
        no_leak(&format!(
            "{:?}",
            RememberIdentity {
                label: "VNC Desk",
                username: Some("viewer"),
                identity: &t,
                allow_unencrypted: true,
            }
        ));
        let held = crate::remember::Held::new_identity(
            Secret::from_slice(b"typed-pw"),
            None,
            &t,
            "VNC Desk",
            false,
        );
        no_leak(&format!("{held:?}"));
        assert!(!format!("{held:?}").contains("typed-pw"));
        let p = tmp("vnc-debug");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = remember_vnc(&mut s, &t, false, b"pw");
        let c = s.details(&id).expect("details");
        no_leak(&format!("{c:?}"));
        no_leak(&format!("{s:?}"));
        no_leak(&std::fs::read_to_string(&p).expect("index"));
        let pending = s
            .prepare_release_identity(&id, &to_identity(&t))
            .expect("prepare");
        no_leak(&format!("{pending:?}"));
        for e in [
            Error::NotThisIdentity { id: id.clone() },
            Error::IdentityOnly { id: id.clone() },
        ] {
            no_leak_err(&e);
        }
        assert_eq!(
            Error::NotThisIdentity { id: "c-1".into() }.to_string(),
            "credential \"c-1\" belongs to another VNC server or route"
        );
        assert_eq!(
            identity_only_text("VNC Desk"),
            "The saved password \"VNC Desk\" belongs to a VNC server and isn't used here."
        );
    }

    /// Review B1: a VNC credential with a rejected mark is still `IdentityOnly` on every host path (a host protocol
    /// never sees "rejected" and never offers to update it); the identity path still reports the mark.
    #[test]
    fn a_rejected_vnc_credential_is_identity_only_on_host_paths() {
        let p = tmp("vnc-rejected");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = remember_vnc(&mut s, &direct(), false, b"vnc-pw");
        s.mark_rejected(&id);
        for host in [SERVER, "db1.example"] {
            let to = Destination {
                host,
                encrypted: true,
                prod: false,
                exact_scope: false,
            };
            for e in [
                s.release_to(&id, &to).expect_err("release_to"),
                s.prepare_release_to(&id, &to)
                    .expect_err("prepare_release_to"),
                s.prepare_release(&id, host).expect_err("prepare_release"),
                s.release_for_host(&id, host).expect_err("release_for_host"),
            ] {
                assert!(matches!(e, Error::IdentityOnly { .. }), "{e}");
                no_leak_err(&e);
            }
        }
        assert!(matches!(
            s.release_identity(&id, &to_identity(&direct())),
            Err(Error::Rejected(_))
        ));
    }

    /// Review N2: `finish_release` re-checks with the destination it was prepared for, so "Stop allowing
    /// unencrypted" between prepare and finish stops an unencrypted release (identity and host paths).
    #[test]
    fn finish_release_rechecks_the_channel_it_was_prepared_for() {
        let p = tmp("vnc-finish");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ident = direct();
        let vnc = remember_vnc(&mut s, &ident, true, b"vnc-pw");
        let plain = IdentityDestination {
            identity: &ident,
            encrypted: false,
            prod: false,
        };
        let pending = s.prepare_release_identity(&vnc, &plain).expect("prepare");
        // Review N3: the identity isn't handed out.
        assert!(pending.host.is_empty());
        let mut c = s.details(&vnc).expect("details");
        c.allow_unencrypted = false;
        s.update(&vnc, c).expect("stop allowing unencrypted");
        let e = s
            .finish_release(pending, Secret::from_slice(b"vnc-pw"))
            .expect_err("re-checked");
        assert!(matches!(e, Error::Unencrypted { prod: false, .. }), "{e}");
        no_leak_err(&e);
        // Encrypted, the same change doesn't stop it.
        let pending = s
            .prepare_release_identity(&vnc, &to_identity(&ident))
            .expect("prepare");
        s.rename(&vnc, "VNC Desk 2").expect("rename");
        assert!(
            s.finish_release(pending, Secret::from_slice(b"vnc-pw"))
                .is_ok()
        );

        let ftp = s
            .remember(
                &Remember {
                    label: "u@ftp.example",
                    username: Some("u"),
                    host: "ftp.example",
                    allow_unencrypted: true,
                },
                &Secret::from_slice(b"ftp-pw"),
            )
            .expect("remember");
        let to = Destination {
            host: "ftp.example",
            encrypted: false,
            prod: false,
            exact_scope: true,
        };
        let pending = s.prepare_release_to(&ftp, &to).expect("prepare");
        assert_eq!(pending.host, "ftp.example");
        let mut c = s.details(&ftp).expect("details");
        c.allow_unencrypted = false;
        s.update(&ftp, c).expect("stop allowing unencrypted");
        assert!(matches!(
            s.finish_release(pending, Secret::from_slice(b"ftp-pw")),
            Err(Error::Unencrypted { prod: false, .. })
        ));
    }

    /// Owner decision on the side effect of the host-byte rule: an internationalised host is matched in its ASCII
    /// (punycode) form; a name with no valid ASCII form, a VNC identity and `user@host` match nothing.
    #[test]
    fn unicode_hosts_match_in_their_punycode_form_and_nothing_else_widens() {
        assert!(host_matches("xn--bcher-kva.example", "bücher.example"));
        assert!(host_matches("*.example", "bücher.example"));
        assert!(host_matches("*", "BÜCHER.example"));
        assert!(host_matches(
            "xn--bcher-kva.example",
            "xn--bcher-kva.example"
        ));
        assert!(
            !host_matches("bücher.example", "bücher.example"),
            "patterns stay ASCII"
        );
        assert!(scope_allows(&[], "bücher.example"));
        assert!(scope_allows(
            &["xn--bcher-kva.example".into()],
            "bücher.example"
        ));
        // Invalid IDNA (a disallowed code point, a bidi mix, a space) matches nothing, not even `*`.
        for bad in [
            "b\u{fffd}cher.example",
            "\u{5d0}a.example",
            "bü cher.example",
        ] {
            assert!(!host_matches("*", bad), "{bad:?}");
            assert!(!scope_allows(&[], bad), "{bad:?}");
        }
        // No conversion makes a non-host match.
        for bad in [
            "vnc/desk.example:5900",
            "vnc/bücher.example:5900",
            "vnc@bastion.example:22/desk.example:5900",
            "user@host",
            "user@bücher.example",
            "a b",
        ] {
            assert!(!host_matches("*", bad), "{bad:?}");
            assert!(!scope_allows(&[], bad), "{bad:?}");
        }
        // Through the store: an exact punycode entry is exact for a Unicode host (unencrypted, jump host).
        let p = tmp("idna");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s
            .remember(
                &Remember {
                    label: "u@bücher",
                    username: Some("u"),
                    host: "xn--bcher-kva.example",
                    allow_unencrypted: true,
                },
                &Secret::from_slice(b"pw"),
            )
            .expect("remember");
        let to = Destination {
            host: "bücher.example",
            encrypted: false,
            prod: false,
            exact_scope: true,
        };
        assert_eq!(
            s.release_to(&id, &to).expect("released").secret.expose(),
            b"pw"
        );
        let e = s
            .release_for_host(&id, "user@bücher.example")
            .expect_err("not a host");
        assert!(matches!(e, Error::HostNotAllowed { ref host, .. } if host == "(not a host name)"));
    }
}
