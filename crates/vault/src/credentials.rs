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

/// The full view of a credential: index fields plus the scope read from the keychain record. No secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    /// Stable id, assigned by [`CredentialStore::add`]; also the keychain account name.
    pub id: String,
    pub label: String,
    pub username: Option<String>,
    pub kind: Kind,
    /// Host patterns (`*` is the only wildcard, matched ASCII case-insensitively) the secret may be sent to.
    /// Empty = any host (a deliberate, labelled choice in the UI, never the default there).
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
    /// "May be typed into a terminal" (AUTO-107): set only by an explicit choice. Without it the password is never written
    /// into a shell session, where whoever controls the account can read it. Even with it: only to a host named in
    /// `hosts`, and only after a person pressed the button. The flag is in the keychain record alone.
    pub in_band: bool,
}

impl Credential {
    /// A new credential (id assigned by [`CredentialStore::add`]).
    pub fn new(label: &str, kind: Kind) -> Credential {
        Credential {
            id: String::new(),
            label: label.to_string(),
            username: None,
            kind,
            hosts: Vec::new(),
            require_presence: false,
            source: None,
            allow_unencrypted: false,
            in_band: false,
        }
    }

    /// Whether `host` is inside this credential's scope. An empty `hosts` list allows any host.
    pub fn allows_host(&self, host: &str) -> bool {
        scope_allows(&self.hosts, host)
    }

    /// Whether the store would take this credential (its id is still to be given).
    pub fn storable(&self) -> bool {
        let mut c = self.clone();
        c.id = "x".into();
        c.validate().is_ok()
    }

    fn index_entry(&self) -> IndexEntry {
        IndexEntry {
            id: self.id.clone(),
            label: self.label.clone(),
            kind: self.kind,
            require_presence: self.require_presence,
            provider: self.source.as_ref().map(ExternalRef::kind),
            unencrypted: self.allow_unencrypted,
            imported: None,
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
        if self.hosts.len() > MAX_HOSTS {
            return Err(Error::Invalid(format!("at most {MAX_HOSTS} host patterns")));
        }
        for p in &self.hosts {
            if !valid_pattern(p) {
                return Err(Error::Invalid(format!(
                    "host pattern `{}` must be 1-255 characters of letters, digits, . - _ : [ ] % and *",
                    p.escape_debug()
                )));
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
        let kept_here = self.kind == Kind::Password && self.source.is_none();
        if self.in_band && !(kept_here && self.hosts.iter().any(|h| !h.contains('*'))) {
            return Err(Error::Invalid(
                "only a password kept in MyXterm, with at least one exact allowed host, may be typed into a terminal".into(),
            ));
        }
        Ok(())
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
    /// Imported from another program and not accepted by a server yet (VAULT-103): the import it came with. While it is
    /// set the secret is released only when a person has just agreed to it ([`Destination::confirmed`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<String>,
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
        if self
            .imported
            .as_deref()
            .is_some_and(|b| check_id(b).is_err())
        {
            return Err(Error::Invalid("the import's name isn't valid".into()));
        }
        Ok(())
    }

    /// Whether a person is asked before each use: "Confirm before use", or an imported password no server has accepted.
    pub fn asks_first(&self) -> bool {
        self.require_presence || self.imported.is_some()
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
    /// A person agreed to this very release: the "Send stored password?" card, Connect on a card that names the
    /// credential, or the "Send saved password" command. Without it an imported password that no server has accepted
    /// stays here (VAULT-103).
    pub confirmed: bool,
    /// Who signs in, where the login's own user name must be the same: a password is one account's, and the wrong
    /// one costs that account a failed sign-in. `None`: the caller compares [`Release::username`] itself.
    pub user: Option<&'a str>,
    /// Typed into a terminal, where the server's own programs read it (AUTO-107), and not part of the sign-in protocol.
    /// Only a credential with "may be typed into a terminal" is released, with `confirmed` and `user`, over an encrypted
    /// channel, to a host that it names exactly.
    pub in_band: bool,
}

/// A [`Destination`] kept for the whole of a release: every rule runs again, on all of it, after the fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    host: String,
    encrypted: bool,
    prod: bool,
    exact_scope: bool,
    confirmed: bool,
    user: Option<String>,
    in_band: bool,
    /// A person asked for it again after a server refused it: the mark doesn't stop this one release.
    again: bool,
}

impl Place {
    fn of(to: &Destination<'_>) -> Place {
        // Without `..`: a new rule can't be forgotten here.
        let Destination {
            host,
            encrypted,
            prod,
            exact_scope,
            confirmed,
            user,
            in_band,
        } = *to;
        Place {
            host: host.to_string(),
            encrypted,
            prod,
            exact_scope,
            confirmed,
            user: user.map(str::to_string),
            in_band,
            again: false,
        }
    }

    fn destination(&self) -> Destination<'_> {
        Destination {
            host: &self.host,
            encrypted: self.encrypted,
            prod: self.prod,
            exact_scope: self.exact_scope,
            confirmed: self.confirmed,
            user: self.user.as_deref(),
            in_band: self.in_band,
        }
    }
}

/// How a login's host list allowed a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScopeResult {
    /// It is listed without a wildcard.
    exact: bool,
    /// Some entry other than "any host" matches it.
    named: bool,
}

impl ScopeResult {
    fn of(hosts: &[String], host: &str) -> ScopeResult {
        ScopeResult {
            exact: hosts.iter().any(|p| exact_pattern(p, host)),
            named: (hosts.iter()).any(|p| !wildcard_only(p) && host_matches(p, host)),
        }
    }
}

impl<'a> Destination<'a> {
    /// An encrypted, authenticated channel to a non-PROD session (the legacy `release_for_host` destination).
    pub(crate) fn legacy(host: &'a str) -> Destination<'a> {
        Destination {
            user: None,
            host,
            encrypted: true,
            prod: false,
            exact_scope: false,
            confirmed: false,
            in_band: false,
        }
    }
}

/// What a secret would be for on an AI agent's connection (MCP-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentUse {
    /// The SSH password prompt of a hop, inside SSH encryption, to a host whose key is pinned.
    SshHop,
    /// A SOCKS5 or HTTP proxy: in clear, to a peer nobody verified. Never released (step-3 review M5).
    Proxy,
}

/// Why [`CredentialStore::release_for_agent`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRefusal {
    /// Proxy passwords are never sent for agents.
    Proxy,
    /// "Confirm with Touch ID before use": a human must be there.
    Presence,
    /// It lives in a password manager: fetching runs a program, never for an agent.
    External,
    /// Only login passwords are sent (not key passphrases).
    NotAPassword,
    /// The credential names no user, or another user.
    UserName,
}

impl AgentRefusal {
    pub fn text(self) -> &'static str {
        match self {
            AgentRefusal::Proxy => "proxy passwords are never sent for agents",
            AgentRefusal::Presence => "it asks for confirmation before each use",
            AgentRefusal::External => "it lives in a password manager",
            AgentRefusal::NotAPassword => "it is not a login password",
            AgentRefusal::UserName => "it is saved for another user name, or for none",
        }
    }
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
#[derive(Debug)]
pub struct PendingRelease {
    pub id: String,
    pub label: String,
    pub username: Option<String>,
    pub kind: Kind,
    /// Where the secret will be fetched from; `None` = stored in the keychain record.
    pub source: Option<ExternalRef>,
    /// The confirmed executable that will be run for an external source.
    pub executable: Option<ExecIdentity>,
    to: Place,
    scope: ScopeResult,
    stored: Option<Secret>,
}

impl PendingRelease {
    /// The host the secret is for (inside the credential's scope).
    pub fn host(&self) -> &str {
        &self.to.host
    }

    pub fn provider(&self) -> Option<ProviderKind> {
        self.source.as_ref().map(ExternalRef::kind)
    }

    /// What the card says before a fetch: "Fetch op://Network/core-sw/password from 1Password for netops@sw1".
    pub fn card_text(&self) -> String {
        let target = match &self.username {
            Some(u) => format!("{u}@{}", self.to.host),
            None => self.to.host.clone(),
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
    !p.is_empty()
        && p.len() <= MAX_PATTERN
        && p.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']' | b'%' | b'*')
        })
}

fn scope_allows(hosts: &[String], host: &str) -> bool {
    hosts.is_empty() || hosts.iter().any(|p| host_matches(p, host))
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
/// case-insensitive. `*.example.com` matches `a.example.com` and `a.b.example.com` but not `example.com`.
pub fn host_matches(pattern: &str, host: &str) -> bool {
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
/// the source byte(s): bit 0 = "may be sent unencrypted", bit 1 = "may be typed into a terminal". Other bits must be 0:
/// a version that doesn't know a flag refuses the record and can't ignore it. Older records read as flags 0.
struct Record {
    kind: Kind,
    username: Option<String>,
    hosts: Vec<String>,
    source: Option<ExternalRef>,
    allow_unencrypted: bool,
    in_band: bool,
    secret: Secret,
}

const RECORD_MAGIC: &[u8; 4] = b"MXK\x01";
const RECORD_MAGIC_V2: &[u8; 4] = b"MXK\x02";
const RECORD_MAGIC_V3: &[u8; 4] = b"MXK\x03";
const FLAG_UNENCRYPTED: u8 = 0x01;
const FLAG_IN_BAND: u8 = 0x02;

pub(crate) fn push_text(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

impl Record {
    fn encode(&self) -> Secret {
        let mut out = Zeroizing::new(Vec::with_capacity(
            64 + self.secret.len() + self.hosts.iter().map(|h| h.len() + 2).sum::<usize>(),
        ));
        let flag = |on: bool, bit: u8| if on { bit } else { 0 };
        let flags =
            flag(self.allow_unencrypted, FLAG_UNENCRYPTED) | flag(self.in_band, FLAG_IN_BAND);
        let v2_layout = flags != 0 || self.source.is_some();
        out.extend_from_slice(if flags != 0 {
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
        let (v2, v3) = match r.take(4).ok_or_else(|| bad("short"))? {
            m if m == RECORD_MAGIC => (false, false),
            m if m == RECORD_MAGIC_V2 => (true, false),
            m if m == RECORD_MAGIC_V3 => (true, true),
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
        let flags = if v3 {
            match r.u8().ok_or_else(|| bad("short"))? {
                f if f != 0 && f & !(FLAG_UNENCRYPTED | FLAG_IN_BAND) == 0 => f,
                _ => return Err(bad("flags")),
            }
        } else {
            0
        };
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
            hosts,
            source,
            allow_unencrypted: flags & FLAG_UNENCRYPTED != 0,
            in_band: flags & FLAG_IN_BAND != 0,
            secret,
        };
        // The record is authoritative, so it gets the same validation as user input (source: syntax only).
        let mut probe = Credential::new("x", rec.kind);
        probe.id = id.to_string();
        probe.username = rec.username.clone();
        probe.hosts = rec.hosts.clone();
        probe.source = rec.source.clone();
        probe.allow_unencrypted = rec.allow_unencrypted;
        probe.in_band = rec.in_band;
        probe.validate().map_err(|_| bad("invalid scope"))?;
        Ok(rec)
    }
}

pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    pub(crate) fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    pub(crate) fn u16(&mut self) -> Option<u16> {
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

const FILE_VERSION: u32 = 2;
/// What is written while no row needs version 2 ([`IndexEntry::imported`]), so that older versions keep reading it.
const FILE_VERSION_PLAIN: u32 = 1;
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
    trust_loaded: Mutex<[bool; ProviderKind::ALL.len()]>,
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
            trust_loaded: Mutex::default(),
            disk: myxterm_paths::store::Fingerprint::of(bytes.as_deref()),
            base: index.clone(),
            on_disk: None,
        })
    }

    /// Replaces the external providers (tests, or a policy that pins executables). Default: [`Providers::system`].
    pub fn with_providers(mut self, providers: Arc<Providers>) -> CredentialStore<S> {
        self.providers = providers;
        self.queue = OnceLock::new();
        self.trust_loaded = Mutex::default();
        self
    }

    /// Uses the process's one queue and its providers. The app does this for every store it opens; a store without it
    /// has a queue of its own, which bounds only what this very value fetches.
    pub fn with_queue(mut self, queue: Arc<FetchQueue>) -> CredentialStore<S> {
        self.providers = queue.providers().clone();
        self.queue = OnceLock::from(queue);
        self.trust_loaded = Mutex::default();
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

    fn trust_lock(&self) -> std::sync::MutexGuard<'_, [bool; ProviderKind::ALL.len()]> {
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

    /// The index as its file is now, not as this value read it.
    fn index_now(&self) -> Result<Vec<IndexEntry>> {
        let bytes = myxterm_paths::store::read_for_load(&self.path)
            .map_err(|e| Error::Io(self.path.clone(), e))?;
        bytes.map_or_else(|| Ok(Vec::new()), |b| parse_index(&self.path, &b))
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
        self.record_of(entry)
    }

    /// The keychain record that belongs to `entry`.
    fn record_of(&self, entry: IndexEntry) -> Result<(IndexEntry, Record)> {
        let id = entry.id.as_str();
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
            hosts: rec.hosts,
            require_presence: e.require_presence,
            source: rec.source,
            allow_unencrypted: rec.allow_unencrypted,
            in_band: rec.in_band,
        })
    }

    /// Whether credential `id` may be sent to `host`, judged by the scope in the keychain record (never by a file).
    /// Unknown ids are `Ok(false)`.
    pub fn allows_host(&self, id: &str, host: &str) -> Result<bool> {
        if self.get(id).is_none() {
            return Ok(false);
        }
        let (_, rec) = self.record(id)?;
        Ok(scope_allows(&rec.hosts, host))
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

    /// A saved password for an AI agent's connection (MCP-001, review R2-M5, step-3 review M5). One read of the
    /// record, every rule at once (no check-then-use): never for a proxy; only a stored login password (no password
    /// manager source, no "confirm before use"); only with the user name `user` saved in the record (none never
    /// passes); and the destination rules of a PROD session with an exact host scope (an any-host or wildcard-only
    /// credential never qualifies). A credential marked rejected is refused, as for every automatic release. The
    /// vault's scope names hosts, not ports: the caller enforces the port.
    pub fn release_for_agent(
        &self,
        id: &str,
        host: &str,
        user: &str,
        used_for: AgentUse,
    ) -> Result<Release> {
        let refuse = |why| {
            Err(Error::NotForAgents {
                id: id.to_string(),
                why,
            })
        };
        if used_for == AgentUse::Proxy {
            return refuse(AgentRefusal::Proxy);
        }
        if self.rejected.contains(id) {
            return Err(Error::Rejected(id.to_string()));
        }
        let (entry, rec) = self.record(id)?;
        if entry.imported.is_some() {
            return Err(Error::NotAccepted(id.to_string()));
        }
        if entry.require_presence {
            return refuse(AgentRefusal::Presence);
        }
        if rec.source.is_some() {
            return refuse(AgentRefusal::External);
        }
        if rec.kind != Kind::Password {
            return refuse(AgentRefusal::NotAPassword);
        }
        if rec.username.as_deref() != Some(user) {
            return refuse(AgentRefusal::UserName);
        }
        if !scope_allows(&rec.hosts, host) {
            return Err(Error::HostNotAllowed {
                id: id.to_string(),
                host: host.to_string(),
            });
        }
        if !rec.hosts.iter().any(|p| exact_pattern(p, host)) {
            return Err(Error::ScopeNotExact {
                id: id.to_string(),
                host: host.to_string(),
            });
        }
        Ok(Release {
            username: rec.username,
            secret: rec.secret,
        })
    }

    /// Step 1 of a release, synchronous and cheap: rejected mark, keychain record, scope, and for an external source
    /// the confirmed executable (nothing is run). The result says what the consent card shows. The destination is an
    /// encrypted channel to a non-PROD session; see [`CredentialStore::prepare_release_to`] for the others.
    pub fn prepare_release(&self, id: &str, host: &str) -> Result<PendingRelease> {
        self.prepare_release_to(id, &Destination::legacy(host))
    }

    /// [`CredentialStore::prepare_release`] for an explicit [`Destination`] (channel encryption, PROD).
    pub fn prepare_release_to(&self, id: &str, to: &Destination<'_>) -> Result<PendingRelease> {
        self.checked(self.record(id)?, to, false)
    }

    /// The same after a person pressed "Get it again" for a login that a server refused: that mark doesn't stop this one release,
    /// and stays for every other until a server accepts the password.
    pub fn prepare_release_again(&self, id: &str, to: &Destination<'_>) -> Result<PendingRelease> {
        self.checked(self.record(id)?, to, true)
    }

    /// Every rule of a release, on one reading of the login.
    fn checked(
        &self,
        (entry, rec): (IndexEntry, Record),
        to: &Destination<'_>,
        again: bool,
    ) -> Result<PendingRelease> {
        let (id, host) = (entry.id.as_str(), to.host);
        if rec.kind == Kind::KeyPassphrase {
            return Err(Error::KeyPassphrase(id.to_string()));
        }
        // Before "the server refused it": else the card offers to replace another user's password with this one's.
        if let (Some(user), Some(of)) = (to.user, rec.username.as_deref())
            && user != of
        {
            return Err(Error::OtherUser {
                id: id.to_string(),
                of: of.to_string(),
            });
        }
        if !again && self.rejected.contains(id) {
            return Err(Error::Rejected(id.to_string()));
        }
        if rec.kind != Kind::Password {
            // Only a login password goes to a server: a new kind is refused until somebody decides otherwise.
            return Err(Error::Invalid(
                "this credential isn't a login password; it is never sent to a server".into(),
            ));
        }
        if entry.imported.is_some() && !to.confirmed {
            return Err(Error::NotAccepted(id.to_string()));
        }
        if !scope_allows(&rec.hosts, host) {
            return Err(Error::HostNotAllowed {
                id: id.to_string(),
                host: host.to_string(),
            });
        }
        let scope = ScopeResult::of(&rec.hosts, host);
        let exact = scope.exact;
        if to.prod && !scope.named {
            return Err(Error::AnyHostToProd(id.to_string()));
        }
        if !to.encrypted && (to.prod || !rec.allow_unencrypted || !exact) {
            return Err(Error::Unencrypted {
                id: id.to_string(),
                prod: to.prod,
            });
        }
        if to.in_band {
            // `sudo` asks for the login's password, so the record has to say whose it is; root's may be without a name.
            let named = match (to.user, rec.username.as_deref()) {
                (Some("root"), None) => true,
                (Some(want), Some(of)) => want == of,
                _ => false,
            };
            if !(rec.in_band && to.confirmed && to.encrypted && exact && named) {
                return Err(Error::NotIntoTerminal(id.to_string()));
            }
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
            to: Place {
                again,
                ..Place::of(to)
            },
            scope,
            id: entry.id,
            label: entry.label,
            username: rec.username,
            kind: rec.kind,
            stored: rec.source.is_none().then_some(rec.secret),
            source: rec.source,
            executable,
        })
    }

    /// Whether the manager could answer `pending` now, as far as that is known without running anything.
    pub fn ready(&self, pending: &PendingRelease) -> Result<()> {
        match pending.provider() {
            Some(kind) => self.providers.get(kind).ready(),
            None => Ok(()),
        }
    }

    /// Step 2: the secret. A stored one is ready at once; an external one is queued on its provider's worker thread
    /// (never the caller's thread). Await the handle, or `wait` on a non-UI thread; dropping it cancels.
    pub fn fetch(&self, pending: &PendingRelease, opts: FetchOptions) -> FetchHandle {
        match (&pending.source, &pending.stored) {
            (Some(src), _) => match &pending.executable {
                Some(program) => (self.fetch_queue()).fetch(src.clone(), program.clone(), opts),
                // `checked` never leaves it out.
                None => FetchHandle::done(
                    src.kind(),
                    Err(external::provider_err(src.kind(), Problem::Internal)),
                ),
            },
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

    /// Step 3, right before the secret is used: a fetch can take a minute, and the login may have been changed since, here,
    /// in another window or by another MyXterm. So the index is read from its file again and the record from the
    /// keychain, whatever this value knew, and every rule of step 1 runs again on the same whole destination. The secret
    /// is handed out only if the source, the user name, the way the host list allows the host and the program are the
    /// same as before.
    ///
    /// The marks of refused logins are this value's: the app calls this on a store it opened just now, which has them all.
    pub fn finish_release(&self, pending: PendingRelease, secret: Secret) -> Result<Release> {
        let gone = |id: &str| Error::ChangedMeanwhile(id.to_string());
        let entry = self
            .index_now()?
            .into_iter()
            .find(|e| e.id == pending.id)
            .ok_or_else(|| gone(&pending.id))?;
        let now = self.record_of(entry).map_err(|e| match e {
            Error::MissingSecret(id) | Error::Inconsistent(id) => gone(&id),
            other => other,
        })?;
        let again = self.checked(now, &pending.to.destination(), pending.to.again)?;
        let same_program = match (&pending.executable, &again.executable) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_file(b),
            _ => false,
        };
        if again.source != pending.source
            || again.username != pending.username
            || again.scope != pending.scope
            || !same_program
        {
            return Err(gone(&pending.id));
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
        if self.get(id).is_some() {
            self.rejected.insert(id.to_string());
        }
    }

    pub fn is_rejected(&self, id: &str) -> bool {
        self.rejected.contains(id)
    }

    /// The user confirmed a rejected credential again (a deliberate act in the UI).
    pub fn confirm(&mut self, id: &str) {
        self.rejected.remove(id);
    }

    /// "Remember this password" (VAULT_R1 §5): a new named credential scoped to exactly `r.host`, holding `secret`.
    /// Call it only after the protocol reported a successful sign-in with this secret. Refuses a host that is not
    /// one exact name (a `*` would widen the scope) and never creates an any-host credential. Returns the new id.
    pub fn remember(&mut self, r: &Remember<'_>, secret: &Secret) -> Result<String> {
        let host = r.host.trim();
        if host.is_empty() || host.contains('*') || !valid_pattern(host) {
            return Err(Error::Invalid(format!(
                "`{}` isn't one exact host name, so it can't be the scope of a remembered password",
                host.escape_debug()
            )));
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

    /// Adds a credential (a fresh id is assigned). The keychain record is written first; if that fails, nothing is
    /// saved. If saving the index then fails, the keychain item is deleted again.
    pub fn add(&mut self, credential: Credential, secret: &Secret) -> Result<String> {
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
            hosts: credential.hosts.clone(),
            source: credential.source.clone(),
            allow_unencrypted: credential.allow_unencrypted,
            in_band: credential.in_band,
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
        // The user's own password now. If this write fails they are asked once more before it is used.
        let _ = self.accepted(id);
        Ok(())
    }

    /// A server accepted this credential's secret: an imported one is like any other from now on. Writes its row only.
    /// `false`: there was nothing to change.
    pub fn accepted(&mut self, id: &str) -> Result<bool> {
        let Some(pos) = (self.index.iter()).position(|c| c.id == id && c.imported.is_some()) else {
            return Ok(false);
        };
        let old = self.index[pos].imported.take();
        if let Err(e) = self.save() {
            self.index[pos].imported = old;
            self.adopt_disk();
            return Err(e);
        }
        Ok(true)
    }

    /// Adds the passwords of one import (VAULT-103), marked as not accepted yet: [`Self::begin_import`], the keychain
    /// items, [`Self::finish_import`]. Returns the ids in the order given, as far as they were stored, and the error
    /// that ended it.
    pub fn add_import(
        &mut self,
        batch: &str,
        list: &[(Credential, Secret)],
    ) -> Result<(Vec<String>, Option<Error>)> {
        let items = self.begin_import(batch, list)?;
        let (ids, failed) = store_import(&self.secrets, &items);
        let (kept, orphan) = self.finish_import(batch, &ids);
        Ok((kept, failed.or(orphan)))
    }

    /// Step 1 of an import: checks every credential, then saves the rows, before any keychain item is written. So a
    /// crash in between leaves no item that nothing lists: only rows that release nothing and that the user can remove
    /// like any other. Step 2 is [`store_import`], which may wait for a keychain dialog and needs no lock.
    pub fn begin_import(
        &mut self,
        batch: &str,
        list: &[(Credential, Secret)],
    ) -> Result<Vec<ImportItem>> {
        check_id(batch)?;
        if self.index.len() + list.len() > MAX_CREDENTIALS {
            return Err(Error::Invalid(format!(
                "at most {MAX_CREDENTIALS} credentials"
            )));
        }
        let mut rows = Vec::with_capacity(list.len());
        let mut items = Vec::with_capacity(list.len());
        for (c, secret) in list {
            check_credential_secret(secret)?;
            if c.source.is_some() || c.kind != Kind::Password || c.hosts.is_empty() {
                return Err(Error::Invalid(
                    "an imported password needs a host and its own secret".into(),
                ));
            }
            let mut c = c.clone();
            c.id = new_id()?;
            while self.get(&c.id).is_some() || rows.iter().any(|r: &IndexEntry| r.id == c.id) {
                c.id = new_id()?;
            }
            c.validate()?;
            let blob = Record {
                kind: c.kind,
                username: c.username.clone(),
                hosts: c.hosts.clone(),
                source: None,
                allow_unencrypted: c.allow_unencrypted,
                // Not a choice that a file may bring.
                in_band: false,
                secret: Secret::from_slice(secret.expose()),
            }
            .encode_checked()?;
            let mut row = c.index_entry();
            row.imported = Some(batch.to_string());
            rows.push(row);
            items.push(ImportItem { id: c.id, blob });
        }
        let before = self.index.clone();
        self.index.extend(rows);
        if let Err(e) = self.save() {
            self.index = before;
            self.adopt_disk();
            return Err(e);
        }
        Ok(items)
    }

    /// Step 3, on the index as it is now: other writes were possible during step 2, "Remove" among them. Of `stored`,
    /// the ids whose row is still there; an item without its row is deleted again, so that no password stays in the
    /// keychain that nothing lists. The rows of this import that got no item go.
    pub fn finish_import(
        &mut self,
        batch: &str,
        stored: &[String],
    ) -> (Vec<String>, Option<Error>) {
        let mut failed = None;
        let mut kept = Vec::with_capacity(stored.len());
        for id in stored {
            if self.get(id).is_some() {
                kept.push(id.clone());
            } else if let Err(e) = self.secrets.delete(id) {
                failed = Some(e);
            }
        }
        let before = self.index.clone();
        (self.index).retain(|c| c.imported.as_deref() != Some(batch) || kept.contains(&c.id));
        if self.index.len() != before.len() && self.save().is_err() {
            // They release nothing, and they stay visible.
            self.index = before;
            self.adopt_disk();
        }
        (kept, failed)
    }

    /// Removes what is left of an import: its credentials that no server has accepted. The rows go first, as in
    /// [`Self::delete`]: if another process changed one of them (a server just accepted it), nothing is removed and
    /// no secret is lost. The rows of items the keychain keeps come back. Returns the removed ids and the error that
    /// ended it.
    pub fn remove_import(&mut self, batch: &str) -> (Vec<String>, Option<Error>) {
        let before = self.index.clone();
        let (rows, rest): (Vec<IndexEntry>, Vec<IndexEntry>) =
            (before.iter().cloned()).partition(|c| c.imported.as_deref() == Some(batch));
        self.index = rest;
        if let Err(e) = self.save() {
            self.index = before;
            self.adopt_disk();
            return (Vec::new(), Some(e));
        }
        let mut gone = Vec::with_capacity(rows.len());
        let mut kept = Vec::new();
        let mut failed = None;
        for row in rows {
            // After the first refusal the rest isn't tried: each could be another dialog.
            let r = match failed {
                None => self.secrets.delete(&row.id),
                Some(_) => Ok(false),
            };
            match (r, &failed) {
                (Ok(_), None) => gone.push(row.id),
                (Err(e), _) => {
                    failed = Some(e);
                    kept.push(row);
                }
                _ => kept.push(row),
            }
        }
        if !kept.is_empty() {
            self.index.extend(kept);
            if let Err(e) = self.save() {
                self.adopt_disk();
                failed = Some(e);
            }
        }
        for id in &gone {
            self.rejected.remove(id);
        }
        (gone, failed)
    }

    /// Renames (index only; the keychain is not touched).
    pub fn rename(&mut self, id: &str, label: &str) -> Result<()> {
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
    pub fn update(&mut self, id: &str, mut credential: Credential) -> Result<()> {
        let pos = self
            .index
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        credential.id = id.to_string();
        credential.validate()?;
        let (_, old_rec) = self.record(id)?;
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
            hosts: credential.hosts.clone(),
            source: credential.source.clone(),
            allow_unencrypted: credential.allow_unencrypted,
            in_band: credential.in_band,
            secret,
        };
        self.secrets.set(id, &new_rec.encode_checked()?)?;
        let mut row = credential.index_entry();
        // The mark is about the secret kept here: with a password manager as the source there is none any more.
        row.imported = (self.index[pos].imported.clone())
            .filter(|_| row.provider.is_none() && row.kind == Kind::Password);
        let old = std::mem::replace(&mut self.index[pos], row);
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
                version: if index.iter().any(|c| c.imported.is_some()) {
                    FILE_VERSION
                } else {
                    FILE_VERSION_PLAIN
                },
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

/// One password of an import between its steps ([`CredentialStore::begin_import`]): the keychain record to write.
pub struct ImportItem {
    id: String,
    blob: Secret,
}

impl ImportItem {
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl std::fmt::Debug for ImportItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ImportItem").field(&self.id).finish()
    }
}

/// Step 2 of an import: the keychain items, until one is refused. The ids stored, and the error that ended it.
pub fn store_import<S: SecretStore + ?Sized>(
    secrets: &S,
    items: &[ImportItem],
) -> (Vec<String>, Option<Error>) {
    let mut ids = Vec::with_capacity(items.len());
    for i in items {
        if let Err(e) = secrets.set(&i.id, &i.blob) {
            return (ids, Some(e));
        }
        ids.push(i.id.clone());
    }
    (ids, None)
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
    // The version by itself first: a newer file may have fields that this one refuses, and the reason to give is the
    // version.
    #[derive(Deserialize)]
    struct Version {
        #[serde(default)]
        version: u32,
    }
    let bad = |e: toml::de::Error| Error::Parse(path.to_path_buf(), e.to_string());
    let Version { version } = toml::from_str(text).map_err(bad)?;
    if version > FILE_VERSION {
        return Err(Error::Parse(
            path.to_path_buf(),
            format!("file version {version} is newer than this MyXterm supports ({FILE_VERSION})"),
        ));
    }
    let file: File = toml::from_str(text).map_err(bad)?;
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

    fn imported(label: &str, host: &str) -> (Credential, Secret) {
        let mut c = Credential::new(label, Kind::Password);
        c.username = Some("ops".into());
        c.hosts = vec![host.into()];
        (c, Secret::from_slice(label.as_bytes()))
    }

    /// VAULT-103: an imported password goes nowhere by itself until a server accepted it, whatever is edited meanwhile.
    #[test]
    fn an_imported_password_waits_for_a_person() {
        let p = tmp("imported");
        let store = TestStore::default();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let own = s
            .add(sample(), &Secret::from_slice(b"own"))
            .expect("the user's own");
        let version = |v: &str| {
            let text = std::fs::read_to_string(&p).expect("file");
            assert!(text.contains(&format!("version = {v}\n")), "{text}");
        };
        version("1");
        let list = [imported("one", "a.example"), imported("two", "b.example")];
        let (ids, failed) = s.add_import("i-1", &list).expect("import");
        assert!(ids.len() == 2 && failed.is_none());
        version("2");

        let to = |confirmed| Destination {
            user: None,
            confirmed,
            ..Destination::legacy("a.example")
        };
        let refused = |r: Result<Release>| matches!(r, Err(Error::NotAccepted(_)));
        let mut s = CredentialStore::load(&p, &store).expect("after a restart");
        let id = ids[0].as_str();
        assert!(s.get(id).expect("row").asks_first());
        assert!(refused(s.release_to(id, &to(false))));
        assert!(refused(s.release_for_host(id, "a.example")));
        assert!(refused(s.release_for_agent(
            id,
            "a.example",
            "ops",
            AgentUse::SshHop
        )));
        assert_eq!(
            s.release_to(id, &to(true)).expect("agreed").secret.expose(),
            b"one"
        );
        // Agreeing doesn't widen anything.
        assert!(matches!(
            s.release_to(&ids[1], &to(true)),
            Err(Error::HostNotAllowed { .. })
        ));

        // Edited or renamed: still not accepted.
        s.rename(id, "renamed").expect("rename");
        let details = s.details(id).expect("details");
        s.update(id, details).expect("update");
        assert!(refused(s.release_to(id, &to(false))));

        assert!(s.accepted(id).expect("accepted"));
        assert!(!s.accepted(id).expect("once") && !s.accepted(&own).expect("not imported"));
        let mut s = CredentialStore::load(&p, &store).expect("reload");
        assert!(s.release_to(id, &to(false)).is_ok());
        assert!(
            refused(s.release_to(&ids[1], &to(false))),
            "each for itself"
        );
        // A password the user typed is theirs.
        s.rotate(&ids[1], &Secret::from_slice(b"typed"))
            .expect("rotate");
        assert_eq!(s.get(&ids[1]).expect("row").imported, None);
        version("1");
    }

    /// No keychain item is ever left that no row lists: the rows come first, and go again when the keychain refuses.
    #[test]
    fn an_import_that_breaks_off_leaves_nothing_hidden() {
        /// Refuses the second `set`, and looks at the file at the first one.
        struct Breaks {
            path: PathBuf,
            sets: AtomicUsize,
            inner: MemoryStore,
        }
        impl SecretStore for Breaks {
            fn get(&self, id: &str) -> Result<Option<Secret>> {
                self.inner.get(id)
            }
            fn set(&self, id: &str, secret: &Secret) -> Result<()> {
                let text = std::fs::read_to_string(&self.path).unwrap_or_default();
                assert!(text.contains(id), "the row is on disk before its item");
                if self.sets.fetch_add(1, Ordering::SeqCst) == 1 {
                    return Err(Error::Backend("locked".into()));
                }
                self.inner.set(id, secret)
            }
            fn delete(&self, id: &str) -> Result<bool> {
                self.inner.delete(id)
            }
        }
        let p = tmp("import-breaks");
        let store = Breaks {
            path: p.clone(),
            sets: AtomicUsize::new(0),
            inner: MemoryStore::default(),
        };
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let list = [
            imported("one", "a.example"),
            imported("two", "b.example"),
            imported("three", "c.example"),
        ];
        // A crash before the first item: rows only, which release nothing and can be removed.
        let items = s.begin_import("i-0", &list).expect("rows");
        assert!(
            items.len() == 3
                && CredentialStore::load(&p, &store)
                    .expect("load")
                    .list()
                    .len()
                    == 3
        );
        let (gone, failed) = s.remove_import("i-0");
        assert!(gone.len() == 3 && failed.is_none() && s.list().is_empty());

        let (ids, failed) = s.add_import("i-1", &list).expect("started");
        assert!(ids.len() == 1 && matches!(failed, Some(Error::Backend(_))));
        let mut s = CredentialStore::load(&p, &store).expect("reload");
        assert_eq!(s.list().len(), 1);

        // Undo takes what no server accepted, and only of this import.
        let (more, _) = s.add_import("i-2", &list[1..]).expect("again");
        s.accepted(&more[0]).expect("accepted");
        let (gone, failed) = s.remove_import("i-2");
        assert!(gone == more[1..] && failed.is_none());
        assert!(store.inner.get(&more[1]).expect("get").is_none());
        let left: Vec<&str> = s.list().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(left, [ids[0].as_str(), more[0].as_str()]);

        // Nothing is written when one of them can't be stored.
        let mut any = imported("any host", "x");
        any.0.hosts.clear();
        assert!(
            s.add_import("i-3", &[imported("ok", "d.example"), any])
                .is_err()
        );
        assert!(s.add_import("bad name", &list).is_err());
        assert_eq!(s.list().len(), 2);
    }

    /// Fable's code review M1: the rows are removed while the keychain items are still being written (its dialog was
    /// open). Afterwards no item is there that nothing lists, and none is offered to a session.
    #[test]
    fn an_import_removed_while_it_is_stored_leaves_no_password_behind() {
        let p = tmp("import-race");
        let store = TestStore::default();
        let load = || CredentialStore::load(&p, &store).expect("load");
        let list = [imported("one", "a.example"), imported("two", "b.example")];
        let items = load().begin_import("i-1", &list).expect("rows");
        // Somebody else's import is running too: it isn't touched.
        let other = load().begin_import("i-2", &list[..1]).expect("rows");
        let (gone, _) = load().remove_import("i-1");
        assert_eq!(gone.len(), 2);
        let (ids, failed) = store_import(&store, &items);
        assert!(ids.len() == 2 && failed.is_none());
        let (kept, failed) = load().finish_import("i-1", &ids);
        assert!(kept.is_empty() && failed.is_none());
        for i in &items {
            assert!(store.get(i.id()).expect("get").is_none());
        }
        let (ids, _) = store_import(&store, &other);
        assert_eq!(load().finish_import("i-2", &ids).0, ids);
        assert_eq!(load().list().len(), 1);
    }

    /// Fable's code review M2: another process changed one of the rows, so the save is refused. Every secret is still
    /// there.
    #[test]
    fn a_refused_removal_loses_no_password() {
        let p = tmp("import-refused");
        let store = TestStore::default();
        let load = || CredentialStore::load(&p, &store).expect("load");
        let list = [imported("one", "a.example"), imported("two", "b.example")];
        let (ids, _) = load().add_import("i-1", &list).expect("import");
        let mut old = load();
        load().accepted(&ids[1]).expect("a server took it");
        let (gone, failed) = old.remove_import("i-1");
        assert!(gone.is_empty() && failed.is_some(), "{gone:?} {failed:?}");
        for id in &ids {
            assert!(store.get(id).expect("get").is_some());
        }
        // Now that it knows: only the one no server accepted.
        assert_eq!(load().remove_import("i-1").0, ids[..1]);
        assert!(store.get(&ids[1]).expect("get").is_some());
    }

    #[test]
    fn a_newer_file_is_called_newer_whatever_is_in_it() {
        let p = tmp("newer");
        let text = b"version = 9\n[[credential]]\nid = \"x\"\nnew_field = 1\n";
        let e = parse_index(&p, text).expect_err("newer").to_string();
        assert!(e.contains("version 9 is newer"), "{e}");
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
            file_id: None,
            owner_sid: None,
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
        fn joinable(&self, _: &ExternalRef) -> bool {
            true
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
        let got = s.fetch(&p, FetchOptions::default()).wait_result()?;
        s.finish_release(p, got.secret)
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

    /// GHSA-46cm-f6wh-mw2h case 2: the passphrase of a key file is never a login password for any server.
    #[test]
    fn a_key_passphrase_is_never_released_to_a_server() {
        let p = tmp("passphrase-release");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = s
            .add(
                Credential::new("Deploy key", Kind::KeyPassphrase),
                &Secret::from_slice(b"passphrase"),
            )
            .expect("add");
        assert!(
            s.prepare_release(&id, "db1.lab.example").is_err(),
            "a server was offered the passphrase"
        );
        assert!(matches!(
            s.release_for_host(&id, "db1.lab.example"),
            Err(Error::KeyPassphrase(_))
        ));
        assert!(s.secret(&id).is_ok(), "it still unlocks the key");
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
            .expect("fetch")
            .secret,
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
            .expect("fetch")
            .secret;
        let mut moved = op_credential();
        moved.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Network/other/password".into(),
        });
        s.update(&id, moved).expect("update");
        assert!(matches!(
            s.finish_release(pending, secret),
            Err(Error::ChangedMeanwhile(_))
        ));
        // An unrelated change is fine.
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch")
            .secret;
        s.add(sample(), &Secret::from_slice(b"pw"))
            .expect("unrelated");
        s.finish_release(pending, secret).expect("still fine");
        // Deleted meanwhile: refused.
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let secret = s
            .fetch(&pending, FetchOptions::default())
            .wait_result()
            .expect("fetch")
            .secret;
        s.delete(&id).expect("delete");
        assert!(s.finish_release(pending, secret).is_err());
    }

    /// B-M1: the app opens a new store value for each use, so what changed during a fetch is only in the files. Every rule
    /// runs again on the whole destination: PROD, exact scope, the user and the person's consent as well.
    #[cfg(not(windows))]
    #[test]
    fn the_last_look_reads_everything_again_whatever_this_store_knew() {
        let p = tmp("ext-fresh");
        let secrets = MemoryStore::new();
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, &secrets, &f);
        let mut named = op_credential();
        named.hosts = vec!["sw1.core.example".into()];
        let id = s.add_external(named.clone()).expect("add");
        // `s` is the store the release began with; the changes come from another one, as from another window.
        let other = || {
            CredentialStore::load(&p, &secrets)
                .expect("load")
                .with_providers(f.providers.clone())
        };
        let to = Destination {
            user: Some("netops"),
            prod: true,
            exact_scope: true,
            confirmed: true,
            ..Destination::legacy("sw1.core.example")
        };
        let begin = |s: &CredentialStore<&MemoryStore>| {
            let pending = s.prepare_release_to(&id, &to).expect("prepare");
            assert_eq!(pending.to.destination(), to, "the whole destination");
            let got = s.fetch(&pending, FetchOptions::default()).wait_result();
            (pending, got.expect("fetch").secret)
        };
        let change = |c: &Credential| other().update(&id, c.clone()).expect("update");

        let (pending, secret) = begin(&s);
        s.finish_release(pending, secret).expect("nothing changed");

        // Still allowed for the host, but another way: neither PROD nor the exact host would have agreed to it.
        type Change = fn(&mut Credential);
        let changes: [(&str, Change); 5] = [
            ("wildcard", |c| c.hosts = vec!["*.core.example".into()]),
            ("any host", |c| c.hosts = vec!["*".into()]),
            ("another host", |c| {
                c.hosts = vec!["sw2.core.example".into()]
            }),
            ("another user", |c| c.username = Some("root".into())),
            ("another item", |c| {
                c.source = Some(ExternalRef::OnePassword {
                    item_ref: "op://Network/core-sw2/password".into(),
                });
            }),
        ];
        for (what, f) in changes {
            let (pending, secret) = begin(&s);
            let mut c = named.clone();
            f(&mut c);
            change(&c);
            let e = s.finish_release(pending, secret).expect_err(what);
            assert!(!format!("{e:?} {e}").contains(CANARY));
            change(&named);
        }
        // Without PROD and the exact host a wildcard is allowed, but it isn't what was looked at first.
        let pending = s.prepare_release(&id, "sw1.core.example").expect("prepare");
        let mut c = named.clone();
        c.hosts = vec!["*.core.example".into()];
        change(&c);
        assert!(matches!(
            s.finish_release(pending, Secret::from_slice(b"x")),
            Err(Error::ChangedMeanwhile(_))
        ));
        // Something that has nothing to do with this host is no reason to stop.
        c = named.clone();
        change(&c);
        let (pending, secret) = begin(&s);
        c.hosts.push("sw9.core.example".into());
        c.label = "Renamed".into();
        change(&c);
        s.finish_release(pending, secret).expect("the same for us");

        // The program was replaced, or its confirmation taken back in another window.
        let (pending, secret) = begin(&s);
        f.changed.store(true, Ordering::SeqCst);
        assert!(matches!(
            other().finish_release(pending, secret),
            Err(Error::Untrusted(_))
        ));
        f.changed.store(false, Ordering::SeqCst);
        let (pending, secret) = begin(&s);
        other()
            .forget_provider(ProviderKind::OnePassword)
            .expect("forget");
        assert!(matches!(
            other().finish_release(pending, secret),
            Err(Error::Untrusted(_))
        ));
        other()
            .confirm_provider(&fake_identity(ProviderKind::OnePassword))
            .expect("confirm");

        // Refused by a server for another tab meanwhile: the app's fresh store carries the mark.
        let (pending, secret) = begin(&s);
        let mut fresh = other();
        fresh.mark_rejected(&id);
        assert!(matches!(
            fresh.finish_release(pending, secret),
            Err(Error::Rejected(_))
        ));

        // Deleted.
        let (pending, secret) = begin(&s);
        other().delete(&id).expect("delete");
        assert!(matches!(
            s.finish_release(pending, secret),
            Err(Error::ChangedMeanwhile(_))
        ));
    }

    /// B-M2 with fifty stores, as "Open all" makes them: one run, and each waiter's own destination decides for itself.
    #[cfg(not(windows))]
    #[test]
    fn stores_with_the_same_queue_share_a_run_and_nothing_else() {
        let p = tmp("ext-queue");
        let secrets = MemoryStore::new();
        // The program answers when the test says so.
        static GO: AtomicBool = AtomicBool::new(false);
        let f = fake_providers(|| {
            while !GO.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Ok(Secret::from_slice(CANARY.as_bytes()))
        });
        let queue = Arc::new(FetchQueue::new(f.providers.clone()));
        let open = || {
            CredentialStore::load(&p, &secrets)
                .expect("load")
                .with_queue(queue.clone())
        };
        let id = {
            let mut s = open();
            s.confirm_provider(&fake_identity(ProviderKind::OnePassword))
                .expect("confirm");
            s.add_external(op_credential()).expect("add")
        };
        // Out of scope: refused before anything is asked for, beside the others.
        assert!(matches!(
            open().prepare_release(&id, "db.example"),
            Err(Error::HostNotAllowed { .. })
        ));
        let waiting: Vec<_> = (0..50)
            .map(|n| {
                let s = open();
                let to = s
                    .prepare_release(&id, &format!("sw{n}.core.example"))
                    .expect("prepare");
                let h = s.fetch(&to, FetchOptions::default());
                (to, h)
            })
            .collect();
        assert_eq!(queue.load(), (1, 50));
        GO.store(true, Ordering::SeqCst);
        // While they wait, the login loses all but one of the hosts.
        let mut c = op_credential();
        c.hosts = vec!["*7.core.example".into()];
        open().update(&id, c).expect("update");
        for (n, (to, h)) in waiting.into_iter().enumerate() {
            let got = h.wait_result().expect("fetched");
            let done = open().finish_release(to, got.secret);
            assert_eq!(done.is_ok(), n % 10 == 7, "sw{n}: {done:?}");
        }
        assert_eq!(f.calls.load(Ordering::SeqCst), 1);
        assert_eq!(queue.load(), (0, 0));
        release(&open(), &id, "sw7.core.example").expect("a later tab");
        assert_eq!(f.calls.load(Ordering::SeqCst), 2, "fetches again");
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

    /// MCP-001 (review R2-M5, step-3 review M5): what an AI agent's connection can be given, each rule on its own.
    #[test]
    fn an_agent_gets_only_a_stored_password_for_its_exact_host_and_user() {
        let p = tmp("agent-release");
        let store = TestStore::default();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let secret = Secret::from_slice(b"lab-pass-123");
        let mut ok = Credential::new("lab web", Kind::Password);
        ok.username = Some("ops".into());
        ok.hosts = vec!["web1.lab.example".into()];
        let id = s.add(ok.clone(), &secret).expect("add");
        let r = s
            .release_for_agent(&id, "web1.lab.example", "ops", AgentUse::SshHop)
            .expect("released");
        assert_eq!(r.secret.expose(), b"lab-pass-123");
        let refused = |r: Result<Release>, why| {
            assert!(
                matches!(r, Err(Error::NotForAgents { why: w, .. }) if w == why),
                "{why:?}"
            );
        };
        refused(
            s.release_for_agent(&id, "web1.lab.example", "ops", AgentUse::Proxy),
            AgentRefusal::Proxy,
        );
        refused(
            s.release_for_agent(&id, "web1.lab.example", "root", AgentUse::SshHop),
            AgentRefusal::UserName,
        );
        // A forged grant or an edited profile pointing the credential elsewhere gets nothing.
        assert!(matches!(
            s.release_for_agent(&id, "evil.example", "ops", AgentUse::SshHop),
            Err(Error::HostNotAllowed { .. })
        ));
        let mut wild = ok.clone();
        wild.hosts = vec!["*.lab.example".into()];
        let wid = s.add(wild, &secret).expect("add");
        assert!(matches!(
            s.release_for_agent(&wid, "web1.lab.example", "ops", AgentUse::SshHop),
            Err(Error::ScopeNotExact { .. })
        ));
        let mut any = ok.clone();
        any.hosts = vec![];
        let aid = s.add(any, &secret).expect("add");
        assert!(
            s.release_for_agent(&aid, "web1.lab.example", "ops", AgentUse::SshHop)
                .is_err()
        );
        let mut nouser = ok.clone();
        nouser.username = None;
        let nid = s.add(nouser, &secret).expect("add");
        refused(
            s.release_for_agent(&nid, "web1.lab.example", "ops", AgentUse::SshHop),
            AgentRefusal::UserName,
        );
        let mut presence = ok.clone();
        presence.require_presence = true;
        let pid = s.add(presence, &secret).expect("add");
        refused(
            s.release_for_agent(&pid, "web1.lab.example", "ops", AgentUse::SshHop),
            AgentRefusal::Presence,
        );
        let mut phrase = ok.clone();
        phrase.kind = Kind::KeyPassphrase;
        let kid = s.add(phrase, &secret).expect("add");
        refused(
            s.release_for_agent(&kid, "web1.lab.example", "ops", AgentUse::SshHop),
            AgentRefusal::NotAPassword,
        );
        s.mark_rejected(&id);
        assert!(matches!(
            s.release_for_agent(&id, "web1.lab.example", "ops", AgentUse::SshHop),
            Err(Error::Rejected(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_never_gets_a_password_manager_secret() {
        let p = tmp("agent-external");
        let store = TestStore::default();
        let f = fake_providers(|| Ok(Secret::from_slice(CANARY.as_bytes())));
        let mut s = confirmed_store(&p, &store, &f);
        let mut c = op_credential();
        c.hosts = vec!["sw1.core.example".into()];
        let id = s.add_external(c).expect("add");
        assert!(matches!(
            s.release_for_agent(&id, "sw1.core.example", "netops", AgentUse::SshHop),
            Err(Error::NotForAgents {
                why: AgentRefusal::External,
                ..
            })
        ));
    }

    /// ROOT_PASSWORD_R1 M9: a password goes into a terminal only with its own flag, after a press, to a host it names,
    /// for the user it is for.
    #[test]
    fn a_password_is_typed_into_a_terminal_only_with_every_condition() {
        let good = Destination {
            in_band: true,
            confirmed: true,
            user: Some("root"),
            ..Destination::legacy("db1.lab.example")
        };
        let made = |change: &dyn Fn(&mut Credential)| {
            let dir = tempfile::tempdir().expect("dir");
            let mut s = CredentialStore::load(dir.path().join("c.toml"), MemoryStore::new())
                .expect("store");
            let mut c = Credential::new("root of db1", Kind::Password);
            c.hosts = vec!["db1.lab.example".into(), "db*".into()];
            c.in_band = true;
            change(&mut c);
            let id = s.add(c, &Secret::from_slice(b"r00t")).expect("add");
            (s, id, dir)
        };
        let released = |change: &dyn Fn(&mut Credential), to: &Destination<'_>| {
            let (s, id, _dir) = made(change);
            match s.release_to(&id, to) {
                Ok(r) => r.secret.expose() == b"r00t",
                Err(Error::NotIntoTerminal(_) | Error::OtherUser { .. }) => false,
                Err(e) => panic!("{e}"),
            }
        };
        assert!(released(&|_| (), &good));
        assert!(released(&|c| c.username = Some("root".into()), &good));
        let ops = Destination {
            user: Some("ops"),
            ..good
        };
        assert!(released(&|c| c.username = Some("ops".into()), &ops));
        assert!(!released(&|_| (), &ops), "sudo: it has to say whose it is");
        assert!(!released(&|c| c.username = Some("ops".into()), &good));
        assert!(!released(&|c| c.in_band = false, &good));
        for (what, to) in [
            (
                "no press",
                Destination {
                    confirmed: false,
                    ..good
                },
            ),
            ("no name", Destination { user: None, ..good }),
            (
                "in the clear",
                Destination {
                    encrypted: false,
                    ..good
                },
            ),
            (
                "a wildcard",
                Destination {
                    host: "db2.lab.example",
                    ..good
                },
            ),
        ] {
            let either = |c: &mut Credential| c.allow_unencrypted = what == "in the clear";
            let (s, id, _dir) = made(&either);
            assert!(s.release_to(&id, &to).is_err(), "{what}");
        }
        // The flag changes nothing for a sign-in, and stays when the password is changed.
        let (mut s, id, _dir) = made(&|_| ());
        assert!(s.release_for_host(&id, "db1.lab.example").is_ok());
        s.rotate(&id, &Secret::from_slice(b"new")).expect("rotate");
        assert!(s.details(&id).expect("details").in_band);
        // Never by an import, and not without a host by name.
        let mut c = Credential::new("x", Kind::Password);
        c.hosts = vec!["db1".into()];
        c.in_band = true;
        let (ids, _) =
            (s.add_import("batch", &[(c.clone(), Secret::from_slice(b"x"))])).expect("in");
        assert!(!s.details(&ids[0]).expect("details").in_band);
        for bad in [vec![], vec!["*".to_string()], vec!["db*".to_string()]] {
            c.hosts = bad;
            assert!(s.add(c.clone(), &Secret::from_slice(b"x")).is_err());
        }
    }

    /// A version that knows bit 0 alone refuses the record, and this one refuses a bit it doesn't know.
    #[test]
    fn the_terminal_flag_is_bit_one_of_the_record() {
        for (unencrypted, in_band, byte) in [(true, false, 1), (false, true, 2), (true, true, 3)] {
            let rec = Record {
                kind: Kind::Password,
                username: None,
                hosts: vec!["db1".into()],
                source: None,
                allow_unencrypted: unencrypted,
                in_band,
                secret: Secret::from_slice(b"xy"),
            };
            let blob = rec.encode();
            let at = blob.len() - 4 - 2 - 1;
            assert_eq!(
                (&blob.expose()[..4], blob.expose()[at]),
                (&RECORD_MAGIC_V3[..], byte)
            );
            let back = Record::decode("x", &blob).expect("decode");
            assert_eq!(
                (back.allow_unencrypted, back.in_band),
                (unencrypted, in_band)
            );
            let mut more = blob.expose().to_vec();
            more[at] = 4 | byte;
            assert!(Record::decode("x", &Secret::from_slice(&more)).is_err());
        }
    }
}
